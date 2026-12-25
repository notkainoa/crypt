//! Newsletter reading stats and honest Keep / Mute / Unsubscribe / TooSoon advice.
//!
//! "Opened" means the conversation was truly opened (`conversation_viewed.opened_ms > 0`), never
//! merely marked read (`entries.unread = 0`). Older issues that arrived before `conversation_viewed`
//! began recording are ignored so we never advise a sender away from missing data. Opens are only
//! seen here: an issue read on a phone comes back marked read and unopened, so where those are half
//! of the unopened ones or more, the counts are given and no advice is. And nobody is told to leave
//! what they haven't had time for: chances are counted in days the person used the app, not days
//! gone by, so neither a new start nor a holiday reads as a lack of interest.
use crate::{Result, Store};
pub use inbox_api::reading::{Advice, NewsletterReading};
use inbox_api::triage::{BUCKET_EVERYTHING_ELSE, BUCKET_NEWSLETTERS, BUCKET_RECORDS};
use rusqlite::types::Value;
use std::collections::{BTreeSet, HashMap, HashSet};

/// Lookback window for newsletter reading stats (90 days).
pub const WINDOW_DAYS: i64 = 90;
/// Lookback window in milliseconds.
pub const WINDOW_MS: i64 = WINDOW_DAYS * 86_400_000;
/// Grace period after unsubscribing before new mail counts as still sending (2 days).
pub const UNSUB_GRACE_MS: i64 = 2 * 86_400_000;

/// Minimum tracked issues required before advising Keep, Mute, or Unsubscribe.
pub const MIN_ISSUES: u32 = 4;
/// Minimum consecutive recent unopened issues required before advising away on low open rate.
pub const DROP_MIN_STREAK: u32 = 3;
/// Consecutive recent unopened issues that advise away even with earlier opens (below `KEEP_MIN_OPEN_RATE`).
pub const DROP_STREAK: u32 = 5;
/// Open rate at or below this (with `DROP_MIN_STREAK` recent unopened) advises Mute / Unsubscribe.
pub const DROP_MAX_OPEN_RATE: f32 = 0.20;
/// Open rate at or above this protects a sender from the `DROP_STREAK` rule.
pub const KEEP_MIN_OPEN_RATE: f32 = 0.35;

/// Days the person must have used the app after an issue came before leaving it unopened says
/// anything.
pub const CHANCE_DAYS: usize = 3;
/// Days the person must have used the app since a newsletter's first counted issue before any
/// advice to leave it.
pub const MIN_DAYS_USED: u32 = 14;

/// Pure inputs for [`advise`], decoupled from SQLite so every rule can be tested directly.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AdviseInput {
    /// Tracked issues counted since `since_ms`.
    pub issues: u32,
    /// Tracked issues that were truly opened (`conversation_viewed.opened_ms > 0`).
    pub opened: u32,
    /// Consecutive most-recent tracked issues that were never opened.
    pub unopened_in_a_row: u32,
    /// Unopened tracked issues, the newest, that there has hardly been a chance to open yet
    /// (`CHANCE_DAYS`): they count neither way.
    pub too_new: u32,
    /// On how many days the person opened any mail since counting began for this sender.
    pub days_used: u32,
    /// Unopened tracked issues that are marked read, and not by anything done here: they may have
    /// been read in another app.
    pub read_elsewhere: u32,
    /// Issues in the 90-day window that arrived before open tracking began (ignored in `issues`).
    pub untracked_before_tracking: u32,
    /// Whether `conversation_viewed` has recorded at least one event in the profile.
    pub tracking_started: bool,
    /// Whether the sender carries a usable `List-Unsubscribe` header.
    pub can_unsubscribe: bool,
    /// Whether the person already unsubscribed from this sender/list.
    pub already_unsubscribed: bool,
    /// Whether mail kept arriving past `UNSUB_GRACE_MS` after unsubscribing.
    pub still_sending: bool,
    /// Whether the person replied to this sender.
    pub replied: bool,
    /// Whether the person starred mail from this sender.
    pub starred: bool,
    /// Whether the person explicitly set this sender to keep (`sender_choice`).
    pub kept: bool,
}

fn plural_issue(n: u32) -> &'static str {
    if n == 1 { "issue" } else { "issues" }
}

/// Decide one honest suggestion and a plain one-sentence explanation with numbers.
pub fn advise(input: AdviseInput) -> (Advice, String) {
    let issues = input.issues;
    let opened = input.opened.min(issues);
    let streak = input.unopened_in_a_row.min(issues.saturating_sub(opened));
    let older = input.untracked_before_tracking;

    // Protected senders (explicitly kept, replied to, or starred) are never advised away.
    if input.kept {
        let because = if issues > 0 {
            format!("You chose to keep this sender; you opened {opened} of the last {issues}.")
        } else if older > 0 {
            format!(
                "You chose to keep this sender ({older} {} in the last {WINDOW_DAYS} days).",
                plural_issue(older)
            )
        } else {
            "You chose to keep this sender (0 issues counted).".into()
        };
        return (Advice::Keep, because);
    }
    if input.replied {
        let because = if issues > 0 {
            format!("You replied to this sender and opened {opened} of the last {issues}.")
        } else {
            format!(
                "You replied to this sender ({older} {} in the last {WINDOW_DAYS} days).",
                plural_issue(older)
            )
        };
        return (Advice::Keep, because);
    }
    if input.starred {
        let because = if issues > 0 {
            format!("You starred mail from this sender and opened {opened} of the last {issues}.")
        } else {
            format!(
                "You starred mail from this sender ({older} {} in the last {WINDOW_DAYS} days).",
                plural_issue(older)
            )
        };
        return (Advice::Keep, because);
    }

    // Already unsubscribed and still arriving past the grace period: unsubscribe didn't stop it,
    // so suggest muting instead of asking to unsubscribe again (unless the person resumed reading).
    if input.still_sending {
        let resumed_reading = issues >= MIN_ISSUES
            && streak == 0
            && (opened as f32 / issues as f32) >= KEEP_MIN_OPEN_RATE;
        if !resumed_reading {
            let because = if issues > 0 && opened == 0 {
                format!("Still sending after you unsubscribed; you haven't opened the last {issues}.")
            } else if issues > 0 {
                format!(
                    "Still sending after you unsubscribed; you opened {opened} of the last {issues}."
                )
            } else {
                format!(
                    "Still sending after you unsubscribed ({older} {} in the last {WINDOW_DAYS} days).",
                    plural_issue(older)
                )
            };
            return (Advice::Mute, because);
        }
    }

    // Already unsubscribed and nothing has arrived past the grace period: don't nag again.
    if input.already_unsubscribed && !input.still_sending {
        let because = if issues > 0 {
            format!(
                "You already unsubscribed ({opened} of the last {issues} opened); waiting to see if it stops."
            )
        } else {
            format!(
                "You already unsubscribed ({older} {} in the last {WINDOW_DAYS} days); waiting to see if it stops.",
                plural_issue(older)
            )
        };
        return (Advice::TooSoon, because);
    }

    // Never advise from missing data: require open tracking, at least MIN_ISSUES tracked issues,
    // and that tracking began before most of the 90-day issues arrived.
    if !input.tracking_started {
        return (
            Advice::TooSoon,
            format!(
                "Too soon to say: what you open is counted from now on. {older} {} in the last {WINDOW_DAYS} days.",
                plural_issue(older)
            ),
        );
    }
    if older > issues {
        let total = issues.saturating_add(older);
        return (
            Advice::TooSoon,
            format!("{older} of the last {total} came before opens were counted."),
        );
    }
    let too_new = input.too_new.min(streak);
    let (all, issues, streak) = (issues, issues - too_new, streak - too_new);
    if issues < MIN_ISSUES && opened < MIN_ISSUES {
        let new = if too_new > 0 { ", some of them only just here" } else { "" };
        return (Advice::TooSoon, format!("Only {all} {} so far{new}.", plural_issue(all)));
    }

    let open_rate = opened as f32 / issues as f32;
    let low_rate = open_rate <= DROP_MAX_OPEN_RATE && streak >= DROP_MIN_STREAK;
    let cold_streak = streak >= DROP_STREAK && open_rate < KEEP_MIN_OPEN_RATE;

    if (low_rate || cold_streak) && input.days_used < MIN_DAYS_USED {
        return (Advice::TooSoon, format!("You opened {opened} of the first {all}. That's too soon to say anything by."));
    }
    if (low_rate || cold_streak) && input.read_elsewhere * 2 >= issues - opened {
        let elsewhere = input.read_elsewhere;
        return (
            Advice::TooSoon,
            format!("You opened {opened} of the last {issues} here. {elsewhere} more {} marked read, maybe in another app.", if elsewhere == 1 { "is" } else { "are" }),
        );
    }
    if low_rate || cold_streak {
        let advice = if input.can_unsubscribe {
            Advice::Unsubscribe
        } else {
            Advice::Mute
        };
        let because = if opened == 0 {
            format!("You haven't opened the last {issues}.")
        } else if streak >= DROP_STREAK {
            format!("You haven't opened the last {streak} ({opened} of {issues} opened overall).")
        } else {
            format!("You opened {opened} of the last {issues} and haven't opened the last {streak}.")
        };
        return (advice, because);
    }

    (Advice::Keep, format!("You opened {opened} of the last {all}."))
}

struct OptionalTables {
    scope_slot: bool,
    filing: bool,
    filing_override: bool,
    thread_triage: bool,
    triage_overrides: bool,
    ai_thread_held: bool,
    conversation_viewed: bool,
    sender_choice: bool,
    sender_signal: bool,
    unsubscribed: bool,
    compose_unsub: bool,
    blocked_sender: bool,
    write_policy: bool,
    write_job: bool,
}

/// Destination SQL matching `triage::publish_aplos` so archived newsletters use the exact same
/// `@bucket:newsletters` placement precedence as live inbox rows.
fn is_newsletter_sql(t: &OptionalTables, kind_expr: &str, a_col: &str, id_col: &str) -> String {
    let mut parts: Vec<String> = Vec::with_capacity(5);
    if t.triage_overrides {
        parts.push(format!(
            "(SELECT coalesce(\
                CASE o.bucket \
                    WHEN 'receipts_records' THEN '{BUCKET_RECORDS}' \
                    WHEN 'newsletters' THEN '{BUCKET_NEWSLETTERS}' \
                    WHEN 'everything_else' THEN '{BUCKET_EVERYTHING_ELSE}' \
                END, \
                CASE WHEN o.section IN ('needs_you','updates','new_people','waiting_on') THEN o.section END\
             ) FROM triage_overrides o WHERE (o.a,o.conversation)=({a_col},{id_col}) AND o.deleted=0)"
        ));
    }
    match (t.filing_override, t.filing) {
        (true, true) => parts.push(format!(
            "(SELECT CASE {kind_expr} WHEN 'Newsletters' THEN '{BUCKET_NEWSLETTERS}' ELSE 'other' END \
              WHERE EXISTS(SELECT 1 FROM filing_override fo WHERE (fo.a,fo.conversation)=({a_col},{id_col})) \
                 OR EXISTS(SELECT 1 FROM filing f WHERE (f.a,f.id)=({a_col},{id_col}) AND f.basis LIKE 'you moved this sender%'))"
        )),
        (true, false) => parts.push(format!(
            "(SELECT CASE {kind_expr} WHEN 'Newsletters' THEN '{BUCKET_NEWSLETTERS}' ELSE 'other' END \
              WHERE EXISTS(SELECT 1 FROM filing_override fo WHERE (fo.a,fo.conversation)=({a_col},{id_col})))"
        )),
        (false, true) => parts.push(format!(
            "(SELECT CASE {kind_expr} WHEN 'Newsletters' THEN '{BUCKET_NEWSLETTERS}' ELSE 'other' END \
              WHERE EXISTS(SELECT 1 FROM filing f WHERE (f.a,f.id)=({a_col},{id_col}) AND f.basis LIKE 'you moved this sender%'))"
        )),
        (false, false) => {}
    }
    if t.ai_thread_held {
        parts.push(format!(
            "(SELECT h.dest FROM ai_thread_held h WHERE (h.a,h.conversation)=({a_col},{id_col}))"
        ));
    }
    if t.thread_triage {
        parts.push(format!(
            "(SELECT coalesce(\
                CASE t.bucket \
                    WHEN 'receipts_records' THEN '{BUCKET_RECORDS}' \
                    WHEN 'newsletters' THEN '{BUCKET_NEWSLETTERS}' \
                    WHEN 'everything_else' THEN '{BUCKET_EVERYTHING_ELSE}' \
                END, \
                CASE WHEN t.bucket='home' THEN \
                    CASE WHEN t.section IN ('needs_you','updates','new_people','waiting_on') THEN t.section END \
                END\
             ) FROM thread_triage t WHERE (t.a,t.conversation)=({a_col},{id_col}) AND t.state IN ('seeded','ready','stale') AND t.prompt_injection=0)"
        ));
    }
    parts.push(format!(
        "CASE {kind_expr} WHEN 'Newsletters' THEN '{BUCKET_NEWSLETTERS}' ELSE 'other' END"
    ));

    if parts.len() == 1 {
        format!("({})='{BUCKET_NEWSLETTERS}'", parts[0])
    } else {
        format!("coalesce({})='{BUCKET_NEWSLETTERS}'", parts.join(","))
    }
}

struct SenderAcc {
    account: String,
    sender: String,
    clean_name: Option<String>,
    total_in_window: u32,
    issues: u32,
    opened: u32,
    unopened_in_a_row: u32,
    hit_opened: bool,
    read_elsewhere: u32,
    too_new: u32,
    first_issue_ms: i64,
    untracked_before_tracking: u32,
    last_issue_ms: i64,
    last_opened_ms: Option<i64>,
    replied: bool,
    starred: bool,
    unsubscribe: Option<(String, String, inbox_api::mail::Unsubscribe)>,
}

fn advice_rank(r: &NewsletterReading) -> u8 {
    if r.still_sending {
        0
    } else {
        match r.advice {
            Advice::Unsubscribe => 1,
            Advice::Mute => 2,
            Advice::Keep => 3,
            Advice::TooSoon => 4,
        }
    }
}

impl Store {
    fn reading_tables(&self) -> Result<OptionalTables> {
        let mut names = HashSet::new();
        {
            let mut st = self.db.prepare_cached(
                "SELECT name FROM sqlite_master WHERE type='table' AND name IN (\
                    'scope_slot','filing','filing_override','thread_triage','triage_overrides',\
                    'ai_thread_held','conversation_viewed','sender_choice','sender_signal',\
                    'unsubscribed','compose_headers','blocked_sender','write_policy','write_job'\
                )",
            )?;
            for r in st.query_map([], |r| r.get::<_, String>(0))? {
                names.insert(r?);
            }
        }
        let compose_unsub = if names.contains("compose_headers") {
            self.db
                .prepare_cached(
                    "SELECT count(*) FROM pragma_table_info('compose_headers') WHERE name IN ('unsub','unsub_post')",
                )?
                .query_row([], |r| r.get::<_, i64>(0))?
                == 2
        } else {
            false
        };
        Ok(OptionalTables {
            scope_slot: names.contains("scope_slot"),
            filing: names.contains("filing"),
            filing_override: names.contains("filing_override"),
            thread_triage: names.contains("thread_triage"),
            triage_overrides: names.contains("triage_overrides"),
            ai_thread_held: names.contains("ai_thread_held"),
            conversation_viewed: names.contains("conversation_viewed"),
            sender_choice: names.contains("sender_choice"),
            sender_signal: names.contains("sender_signal"),
            unsubscribed: names.contains("unsubscribed"),
            compose_unsub,
            blocked_sender: names.contains("blocked_sender"),
            write_policy: names.contains("write_policy"),
            write_job: names.contains("write_job"),
        })
    }

    /// For every newsletter sender over the last 90 days (archived included, Trash and Spam
    /// excluded): how many issues arrived since open tracking began, how many were truly opened,
    /// and one honest suggestion (`Keep`, `Mute`, `Unsubscribe`, or `TooSoon`).
    pub fn newsletter_reading(&self, now_ms: i64, limit: usize) -> Result<Vec<NewsletterReading>> {
        if limit == 0 {
            return Ok(vec![]);
        }
        let accounts: Vec<String> = self
            .db
            .prepare_cached(
                "SELECT id FROM accounts \
                 WHERE kind!='synthetic' OR NOT EXISTS(SELECT 1 FROM accounts WHERE kind!='synthetic') \
                 ORDER BY rowid",
            )?
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        if accounts.is_empty() {
            return Ok(vec![]);
        }

        let mut own = BTreeSet::new();
        for a in &accounts {
            for addr in self.own_addresses(a)? {
                let addr = addr.trim().to_ascii_lowercase();
                if !addr.is_empty() {
                    own.insert(addr);
                }
            }
        }

        let tables = self.reading_tables()?;
        let window_start = now_ms.saturating_sub(WINDOW_MS);

        let tracking_start_ms: Option<i64> = if tables.conversation_viewed {
            self.db
                .prepare_cached(
                    "SELECT min(t) FROM (\
                        SELECT min(opened_ms) AS t FROM conversation_viewed WHERE opened_ms>0 \
                        UNION ALL \
                        SELECT min(replied_ms) AS t FROM conversation_viewed WHERE replied_ms>0 \
                        UNION ALL \
                        SELECT min(starred_ms) AS t FROM conversation_viewed WHERE starred_ms>0\
                    ) WHERE t IS NOT NULL",
                )?
                .query_row([], |r| r.get(0))?
        } else {
            None
        };
        let tracking_started = tracking_start_ms.is_some();
        let since_ms = tracking_start_ms.map_or(now_ms, |t0| window_start.max(t0));

        let mut kept_senders: HashSet<(String, String)> = HashSet::new();
        if tables.sender_choice {
            let mut st = self.db.prepare_cached(
                "SELECT a,lower(trim(sender)) FROM sender_choice WHERE choice IN ('keep','important')",
            )?;
            for r in st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))? {
                kept_senders.insert(r?);
            }
        }

        let mut blocked_senders: HashSet<String> = HashSet::new();
        if tables.blocked_sender {
            let mut st = self
                .db
                .prepare_cached("SELECT lower(trim(address)) FROM blocked_sender")?;
            for r in st.query_map([], |r| r.get::<_, String>(0))? {
                blocked_senders.insert(r?);
            }
        }

        let mut unsub_by_list: HashMap<(String, String, String), (i64, String)> = HashMap::new();
        let mut unsub_by_sender: HashMap<(String, String), i64> = HashMap::new();
        if tables.unsubscribed {
            let mut st = self.db.prepare_cached(
                "SELECT a,lower(trim(sender)),lower(trim(list)),at_ms,how FROM unsubscribed",
            )?;
            for r in st.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, i64>(3)?,
                    r.get::<_, String>(4)?,
                ))
            })? {
                let (a, sender, list, at_ms, how) = r?;
                unsub_by_sender
                    .entry((a.clone(), sender.clone()))
                    .and_modify(|prev| *prev = (*prev).max(at_ms))
                    .or_insert(at_ms);
                unsub_by_list.insert((a, sender, list), (at_ms, how));
            }
        }

        let mut signal_engaged: HashMap<(String, String), (bool, bool)> = HashMap::new();
        if tables.sender_signal {
            let mut st = self.db.prepare_cached(
                "SELECT a,lower(trim(sender)),replied>0,starred_or_pinned>0 \
                 FROM sender_signal WHERE replied>0 OR starred_or_pinned>0",
            )?;
            for r in st.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, bool>(2)?,
                    r.get::<_, bool>(3)?,
                ))
            })? {
                let (a, sender, rep, star) = r?;
                signal_engaged.insert((a, sender), (rep, star));
            }
        }

        let draft_boxes: Vec<String> = self
            .db
            .prepare_cached("SELECT id FROM collections WHERE role='drafts'")?
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;

        // Build positional parameters: ?1 = window_start, then accounts, own addresses, draft boxes.
        let mut bind: Vec<Value> =
            Vec::with_capacity(1 + accounts.len() + own.len() + draft_boxes.len());
        bind.push(Value::Integer(window_start));

        let acct_start = bind.len() + 1;
        for a in &accounts {
            bind.push(Value::Text(a.clone()));
        }
        let acct_in = (acct_start..=bind.len())
            .map(|i| format!("?{i}"))
            .collect::<Vec<_>>()
            .join(",");

        let own_in = if own.is_empty() {
            None
        } else {
            let start = bind.len() + 1;
            for addr in &own {
                bind.push(Value::Text(addr.clone()));
            }
            Some(
                (start..=bind.len())
                    .map(|i| format!("?{i}"))
                    .collect::<Vec<_>>()
                    .join(","),
            )
        };

        let draft_in = if draft_boxes.is_empty() {
            None
        } else {
            let start = bind.len() + 1;
            for b in &draft_boxes {
                bind.push(Value::Text(b.clone()));
            }
            Some(
                (start..=bind.len())
                    .map(|i| format!("?{i}"))
                    .collect::<Vec<_>>()
                    .join(","),
            )
        };

        let not_own_e2 = match &own_in {
            Some(list) => format!(" AND (lower(trim(e2.endpoint)) NOT IN ({list}) OR e2.author LIKE '% via %')"),
            None => String::new(),
        };
        let not_draft_e2 = match &draft_in {
            Some(list) => format!(
                " AND NOT EXISTS(SELECT 1 FROM memberships dm WHERE (dm.a,dm.entry)=(e2.a,e2.id) AND dm.box IN ({list}))"
            ),
            None => String::new(),
        };
        let own_reply_expr = match &own_in {
            Some(list) => {
                let not_draft_er = match &draft_in {
                    Some(dlist) => format!(
                        " AND NOT EXISTS(SELECT 1 FROM memberships dm WHERE (dm.a,dm.entry)=(er.a,er.id) AND dm.box IN ({dlist}))"
                    ),
                    None => String::new(),
                };
                format!(
                    "EXISTS(SELECT 1 FROM entries er WHERE (er.a,er.conversation)=(c.a,c.id) \
                     AND er.endpoint IS NOT NULL AND lower(trim(er.endpoint)) IN ({list}) \
                     AND er.author NOT LIKE '% via %'{not_draft_er})"
                )
            }
            None => "0".to_owned(),
        };

        let (cv_cols, cv_join) = if tables.conversation_viewed {
            (
                "coalesce(cv.opened_ms,0),coalesce(cv.replied_ms,0)>0,coalesce(cv.starred_ms,0)>0",
                "LEFT JOIN conversation_viewed cv ON (cv.a,cv.conversation)=(c.a,c.id)",
            )
        } else {
            ("0,0,0", "")
        };
        let (unsub_cols, unsub_join) = if tables.compose_unsub {
            (
                "h.unsub,coalesce(h.unsub_post,0)!=0",
                "LEFT JOIN compose_headers h ON (h.a,h.entry)=(e.a,e.id)",
            )
        } else {
            ("NULL,0", "")
        };

        // Marked read, and by nothing done here (a Mark as read, a mute): in another app, perhaps by
        // reading it there.
        let elsewhere = if tables.write_job {
            "e.unread=0 AND NOT EXISTS(SELECT 1 FROM write_job j JOIN write_group g ON g.id=j.op \
             JOIN write_patch p ON p.j=j.j WHERE j.entry=e.id AND g.a=e.a AND p.field='unread' AND p.desired=0)"
        } else {
            "e.unread=0"
        };

        let sql = if tables.scope_slot {
            let is_news = is_newsletter_sql(&tables, "s.kind", "s.a", "s.id");
            format!(
                "SELECT c.a,c.id,e.id,e.date_ms,e.author,lower(trim(e.endpoint)),\
                        {cv_cols},s.f!=0,{own_reply_expr},{unsub_cols},{elsewhere} \
                 FROM scope_slot s \
                 CROSS JOIN conversations c ON (c.a,c.id)=(s.a,s.id) \
                 JOIN entries e ON e.row_id=(\
                     SELECT e2.row_id FROM entries e2 \
                     WHERE (e2.a,e2.conversation)=(c.a,c.id) \
                       AND e2.endpoint IS NOT NULL AND trim(e2.endpoint)!=''{not_own_e2}{not_draft_e2} \
                     ORDER BY e2.date_ms DESC,e2.row_id DESC LIMIT 1\
                 ) \
                 {cv_join} \
                 {unsub_join} \
                 WHERE s.scope='@live' AND s.date>=?1 AND c.last_ms>=?1 AND s.a IN ({acct_in}) \
                   AND {is_news} \
                 ORDER BY e.date_ms DESC,e.row_id DESC"
            )
        } else {
            let kind_expr = match (tables.filing_override, tables.filing) {
                (true, true) => "coalesce((SELECT fo.bundle FROM filing_override fo WHERE (fo.a,fo.conversation)=(c.a,c.id)),(SELECT f.bundle FROM filing f WHERE (f.a,f.id)=(c.a,c.id)),c.category)",
                (true, false) => "coalesce((SELECT fo.bundle FROM filing_override fo WHERE (fo.a,fo.conversation)=(c.a,c.id)),c.category)",
                (false, true) => "coalesce((SELECT f.bundle FROM filing f WHERE (f.a,f.id)=(c.a,c.id)),c.category)",
                (false, false) => "c.category",
            };
            let is_news = is_newsletter_sql(&tables, kind_expr, "c.a", "c.id");
            let policy_trash = if tables.write_policy {
                " OR b.id=(SELECT wp.trash FROM write_policy wp WHERE wp.a=b.a)"
            } else {
                ""
            };
            format!(
                "SELECT c.a,c.id,e.id,e.date_ms,e.author,lower(trim(e.endpoint)),\
                        {cv_cols},\
                        EXISTS(SELECT 1 FROM entries es WHERE (es.a,es.conversation)=(c.a,c.id) AND es.starred!=0),\
                        {own_reply_expr},{unsub_cols},{elsewhere} \
                 FROM conversations c INDEXED BY by_date \
                 JOIN entries e ON e.row_id=(\
                     SELECT e2.row_id FROM entries e2 \
                     WHERE (e2.a,e2.conversation)=(c.a,c.id) \
                       AND e2.endpoint IS NOT NULL AND trim(e2.endpoint)!=''{not_own_e2}{not_draft_e2} \
                     ORDER BY e2.date_ms DESC,e2.row_id DESC LIMIT 1\
                 ) \
                 {cv_join} \
                 {unsub_join} \
                 WHERE c.last_ms>=?1 AND c.a IN ({acct_in}) \
                   AND EXISTS(\
                       SELECT 1 FROM entries el WHERE (el.a,el.conversation)=(c.a,c.id) \
                       AND NOT EXISTS(\
                           SELECT 1 FROM memberships m JOIN collections b ON (b.a,b.id)=(m.a,m.box) \
                           WHERE (m.a,m.entry)=(el.a,el.id) AND (b.role IN ('junk','trash'){policy_trash})\
                       )\
                   ) \
                   AND {is_news} \
                 ORDER BY e.date_ms DESC,e.row_id DESC"
            )
        };

        // The days on which the person opened anything, in order.
        let used: Vec<i64> = if tables.conversation_viewed {
            self.db
                .prepare_cached("SELECT DISTINCT opened_ms/86400000 FROM conversation_viewed WHERE opened_ms>0 AND opened_ms<=?1 ORDER BY 1")?
                .query_map([now_ms], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?
        } else {
            vec![]
        };
        let used_after = |ms: i64| used.len() - used.partition_point(|d| *d <= ms.div_euclid(86_400_000));

        let mut accs: Vec<SenderAcc> = Vec::new();
        let mut by_key: HashMap<(String, String), usize> = HashMap::new();

        {
            let mut st = self.db.prepare(&sql)?;
            let mut rows = st.query(rusqlite::params_from_iter(bind.iter()))?;
            while let Some(r) = rows.next()? {
                let account: String = r.get(0)?;
                let conversation: String = r.get(1)?;
                let entry: String = r.get(2)?;
                let date_ms: i64 = r.get(3)?;
                let author: String = r.get(4)?;
                let sender: String = r.get(5)?;
                let opened_ms: i64 = r.get(6)?;
                let cv_replied: bool = r.get(7)?;
                let cv_starred: bool = r.get(8)?;
                let conv_starred: bool = r.get(9)?;
                let has_own_reply: bool = r.get(10)?;
                let unsub_hdr: Option<String> = r.get(11)?;
                let unsub_post: bool = r.get(12)?;
                let read_elsewhere: bool = r.get(13)?;

                if date_ms < window_start || sender.is_empty() {
                    continue;
                }
                if own.contains(&sender) && !crate::text::relayed(&author) {
                    continue;
                }
                if blocked_senders.contains(&sender) {
                    continue;
                }

                let idx = match by_key.get(&(account.clone(), sender.clone())) {
                    Some(&i) => i,
                    None => {
                        let i = accs.len();
                        by_key.insert((account.clone(), sender.clone()), i);
                        accs.push(SenderAcc {
                            account: account.clone(),
                            sender: sender.clone(),
                            clean_name: None,
                            total_in_window: 0,
                            issues: 0,
                            opened: 0,
                            unopened_in_a_row: 0,
                            hit_opened: false,
                            read_elsewhere: 0,
                            too_new: 0,
                            first_issue_ms: date_ms,
                            untracked_before_tracking: 0,
                            last_issue_ms: date_ms,
                            last_opened_ms: None,
                            replied: false,
                            starred: false,
                            unsubscribe: None,
                        });
                        i
                    }
                };

                let acc = &mut accs[idx];
                acc.total_in_window = acc.total_in_window.saturating_add(1);
                acc.first_issue_ms = acc.first_issue_ms.min(date_ms);
                if date_ms > acc.last_issue_ms {
                    acc.last_issue_ms = date_ms;
                }
                if acc.clean_name.is_none() {
                    acc.clean_name = crate::text::clean_name(&author, Some(&sender));
                }
                acc.replied |= cv_replied || has_own_reply;
                acc.starred |= cv_starred || conv_starred;

                let was_opened = opened_ms > 0;
                if was_opened {
                    acc.last_opened_ms =
                        Some(acc.last_opened_ms.map_or(opened_ms, |prev| prev.max(opened_ms)));
                }

                // Count issues that arrived while open tracking was active (or were explicitly
                // opened once tracking began); ignore older unopened issues so missing data never
                // looks like ignored mail.
                if tracking_started && (date_ms >= since_ms || was_opened) {
                    acc.issues = acc.issues.saturating_add(1);
                    if was_opened {
                        acc.opened = acc.opened.saturating_add(1);
                        acc.hit_opened = true;
                    } else {
                        acc.read_elsewhere += u32::from(read_elsewhere);
                        acc.too_new += u32::from(used_after(date_ms) < CHANCE_DAYS);
                        if !acc.hit_opened {
                            acc.unopened_in_a_row = acc.unopened_in_a_row.saturating_add(1);
                        }
                    }
                } else {
                    acc.untracked_before_tracking = acc.untracked_before_tracking.saturating_add(1);
                }

                if acc.unsubscribe.is_none()
                    && let Some(hdr) = unsub_hdr
                    && let Some(mut u) = crate::unsubscribe::parse(&hdr, unsub_post)
                {
                    let list = crate::unsubscribe::list_key(&u);
                    if let Some((at_ms, how)) =
                        unsub_by_list.get(&(account.clone(), sender.clone(), list))
                    {
                        u.done_ms = Some(*at_ms);
                        u.done_how = Some(how.clone());
                    }
                    acc.unsubscribe = Some((entry, conversation, u));
                }
            }
        }

        let months = (WINDOW_DAYS as f32) / 30.0;
        let mut out: Vec<NewsletterReading> = Vec::with_capacity(accs.len());
        for acc in accs {
            let key = (acc.account.clone(), acc.sender.clone());
            let (sig_replied, sig_starred) = signal_engaged.get(&key).copied().unwrap_or((false, false));
            let replied = acc.replied || sig_replied;
            let starred = acc.starred || sig_starred;
            let kept = kept_senders.contains(&key);

            let unsub_done_ms = match &acc.unsubscribe {
                Some((_, _, u)) => u.done_ms,
                None => unsub_by_sender.get(&key).copied(),
            };
            let already_unsubscribed = unsub_done_ms.is_some();
            let still_sending =
                unsub_done_ms.is_some_and(|done| acc.last_issue_ms > done.saturating_add(UNSUB_GRACE_MS));
            let can_unsubscribe = acc.unsubscribe.is_some() && !already_unsubscribed;

            let (advice, because) = advise(AdviseInput {
                issues: acc.issues,
                opened: acc.opened,
                unopened_in_a_row: acc.unopened_in_a_row,
                read_elsewhere: acc.read_elsewhere,
                too_new: acc.too_new,
                days_used: used_after(since_ms.max(acc.first_issue_ms) - 86_400_000) as u32,
                untracked_before_tracking: acc.untracked_before_tracking,
                tracking_started,
                can_unsubscribe,
                already_unsubscribed,
                still_sending,
                replied,
                starred,
                kept,
            });

            let name = acc.clean_name.unwrap_or_else(|| acc.sender.clone());
            let per_month = (acc.total_in_window as f32) / months;

            out.push(NewsletterReading {
                account: acc.account,
                sender: acc.sender,
                name,
                issues: acc.issues,
                opened: acc.opened,
                last_issue_ms: acc.last_issue_ms,
                last_opened_ms: acc.last_opened_ms,
                unopened_in_a_row: acc.unopened_in_a_row,
                per_month,
                since_ms,
                unsubscribe: acc.unsubscribe,
                still_sending,
                prized: replied || starred || kept,
                advice,
                because,
            });
        }

        out.sort_by(|x, y| {
            advice_rank(x)
                .cmp(&advice_rank(y))
                .then_with(|| y.unopened_in_a_row.cmp(&x.unopened_in_a_row))
                .then_with(|| y.issues.cmp(&x.issues))
                .then_with(|| y.last_issue_ms.cmp(&x.last_issue_ms))
                .then_with(|| x.sender.cmp(&y.sender))
                .then_with(|| x.account.cmp(&y.account))
        });
        out.truncate(limit);
        Ok(out)
    }

    /// What someone would have opened of the demo's newsletters: those already read, but for one
    /// letter's, which look read in another app. For the busy demo mailbox alone (INBOX_DEMO_LOUD).
    pub fn seed_demo_reading(&mut self, now_ms: i64) -> Result<usize> {
        if !self.reading_tables()?.conversation_viewed {
            return Ok(0);
        }
        Ok(self.db.execute(
            "INSERT OR IGNORE INTO conversation_viewed(a,conversation,opened_ms)
             SELECT c.a,c.id,min(c.last_ms+3600000,?1) FROM conversations c JOIN accounts ac ON ac.id=c.a AND ac.kind='synthetic'
              WHERE c.category='Newsletters' AND NOT EXISTS(SELECT 1 FROM entries e WHERE (e.a,e.conversation)=(c.a,c.id) AND (e.unread OR e.endpoint LIKE 'tidenotes@%'))",
            [now_ms],
        )?)
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::Store;
    use inbox_api::{
        AplosJob, DecidedBy, HomeSection, Key, SenderChoiceKind, SidebarBucket, TriageFeedback,
        TriageState,
    };
    use inbox_source as s;
    use std::path::PathBuf;
    use std::time::Instant;

    const DAY: i64 = 86_400_000;
    const BASE_NOW: i64 = 1_780_000_000_000;

    struct Profile(PathBuf);
    impl Profile {
        fn new(name: &str) -> Self {
            let stamp = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos());
            Self(std::env::temp_dir().join(format!(
                "inbox-reading-{name}-{}-{stamp}",
                std::process::id()
            )))
        }
    }
    impl Drop for Profile {
        fn drop(&mut self) {
            let _gone = std::fs::remove_dir_all(&self.0);
        }
    }

    fn register_account(st: &mut Store, id: &str, owner: &str, kind: &str) {
        let d = s::Discovery {
            account: id.into(),
            name: id.into(),
            source_kind: kind.into(),
            identity: s::Actor {
                name: "Test Owner".into(),
                endpoint: Some(owner.into()),
            },
            mark_hue: 0.5,
            filing: s::Filing::Labels,
            capabilities: vec![(s::Feature::Archive, s::Support::Native)],
            stream: "main".into(),
            collections: vec![
                s::Collection {
                    key: format!("{id}:inbox"),
                    name: "Inbox".into(),
                    role: s::Role::Inbox,
                },
                s::Collection {
                    key: format!("{id}:all"),
                    name: "All Mail".into(),
                    role: s::Role::All,
                },
                s::Collection {
                    key: format!("{id}:trash"),
                    name: "Trash".into(),
                    role: s::Role::Trash,
                },
                s::Collection {
                    key: format!("{id}:junk"),
                    name: "Spam".into(),
                    role: s::Role::Junk,
                },
                s::Collection {
                    key: format!("{id}:drafts"),
                    name: "Drafts".into(),
                    role: s::Role::Drafts,
                },
            ],
            label_colors: vec![],
        };
        st.register(&d).expect("register");
    }

    fn test_store(name: &str, enable_proj: bool) -> (Profile, Store) {
        let dir = Profile::new(name);
        let mut st = Store::create(&dir.0, None, true).expect("create");
        st.init_credentials().expect("creds");
        st.init_google().expect("google");
        st.init_outbox().expect("outbox");
        st.init_submissions().expect("submissions");
        st.init_attachments().expect("attachments");
        st.init_search().expect("search");
        if enable_proj {
            st.enable_projection(0).expect("projection");
        }
        register_account(&mut st, "acct1", "owner@example.test", "synthetic");
        (dir, st)
    }

    #[allow(clippy::too_many_arguments)]
    fn ingest_issue(
        st: &mut Store,
        account: &str,
        conv: &str,
        entry: &str,
        from_name: &str,
        from_addr: &str,
        category: &str,
        date_ms: i64,
        unread: bool,
        starred: bool,
        boxes: &[&str],
        unsub: Option<&str>,
    ) {
        let collections: Vec<String> = boxes.iter().map(|b| format!("{account}:{b}")).collect();
        let page = s::ChangePage {
            changes: vec![
                s::Change::Conversation(s::Conversation {
                    key: conv.into(),
                    title: format!("Issue {conv}"),
                    last_ms: date_ms,
                    category: category.into(),
                    team: false,
                }),
                s::Change::Entry(s::Entry {
                    size_estimate: None,
                    key: entry.into(),
                    conversation: conv.into(),
                    author: s::Actor {
                        name: from_name.into(),
                        endpoint: Some(from_addr.into()),
                    },
                    to: vec![],
                    cc: vec![],
                    date_ms,
                    preview: "Newsletter body".into(),
                    unread,
                    starred,
                    collections,
                    parts: vec![],
                    quoted: None,
                    invite: None,
                }),
            ],
            end: s::PageEnd::Complete("1".into()),
        };
        st.ingest(account, "main", page).expect("ingest");
        if let Some(hdr) = unsub {
            st.remember_headers(
                account,
                entry,
                &s::MailHeaders {
                    unsubscribe: Some(hdr.into()),
                    unsubscribe_post: true,
                    bcc: vec![],
                    delivery_addresses: Default::default(),
                    mid: format!("<{entry}@news.test>"),
                    refs: vec![],
                    reply_to: vec![],
                    subject: format!("Issue {conv}"),
                    signals: s::Signals {
                        known: true,
                        list: true,
                        unsubscribe: true,
                        ..Default::default()
                    },
                    authenticated: None,
                },
            )
            .expect("headers");
        }
    }

    /// Seed an anchor open at `at_ms` so `conversation_viewed` began recording at `at_ms`.
    fn seed_tracking_start(st: &mut Store, account: &str, at_ms: i64) {
        ingest_issue(
            st,
            account,
            "anchor-conv",
            "anchor-entry",
            "Friend",
            "friend@people.test",
            "People",
            at_ms - 1000,
            false,
            false,
            &["all"],
            None,
        );
        st.record_conversation_opened(account, "anchor-conv", at_ms)
            .expect("open anchor");
        // And the app used every day since, to read other mail.
        for n in 1..=(BASE_NOW - at_ms).max(0) / DAY {
            let (conv, at) = (format!("used-{account}-{n}"), at_ms + n * DAY);
            if at > BASE_NOW {
                break;
            }
            st.db.execute("INSERT INTO conversations VALUES(?1,?2,'Lunch?',?3,'People',0)", rusqlite::params![account, conv, at]).expect("other mail");
            st.db.execute("INSERT INTO conversation_viewed(a,conversation,opened_ms) VALUES(?1,?2,?3)", rusqlite::params![account, conv, at]).expect("opened");
        }
    }

    // ---- Pure unit tests for `advise(...)` ----

    fn base_input() -> AdviseInput {
        AdviseInput {
            issues: 10,
            opened: 0,
            unopened_in_a_row: 10,
            read_elsewhere: 0,
            too_new: 0,
            days_used: 60,
            untracked_before_tracking: 0,
            tracking_started: true,
            can_unsubscribe: true,
            already_unsubscribed: false,
            still_sending: false,
            replied: false,
            starred: false,
            kept: false,
        }
    }

    #[test]
    fn advise_pure_rules_and_thresholds() {
        // High open rate -> Keep with plain sentence + numbers.
        let (a, why) = advise(AdviseInput {
            issues: 10,
            opened: 9,
            unopened_in_a_row: 0,
            ..base_input()
        });
        assert_eq!(a, Advice::Keep);
        assert_eq!(why, "You opened 9 of the last 10.");

        // 0 of 7 opened with unsubscribe -> Unsubscribe.
        let (a, why) = advise(AdviseInput {
            issues: 7,
            opened: 0,
            unopened_in_a_row: 7,
            ..base_input()
        });
        assert_eq!(a, Advice::Unsubscribe);
        assert_eq!(why, "You haven't opened the last 7.");

        // Same with no unsubscribe -> Mute.
        let (a, why) = advise(AdviseInput {
            issues: 7,
            opened: 0,
            unopened_in_a_row: 7,
            can_unsubscribe: false,
            ..base_input()
        });
        assert_eq!(a, Advice::Mute);
        assert_eq!(why, "You haven't opened the last 7.");

        // Fewer than MIN_ISSUES (4) -> TooSoon.
        for n in 0..MIN_ISSUES {
            let (a, why) = advise(AdviseInput {
                issues: n,
                opened: 0,
                unopened_in_a_row: n,
                ..base_input()
            });
            assert_eq!(a, Advice::TooSoon);
            assert!(why.contains(&n.to_string()));
        }

        // Tracking not started -> TooSoon.
        let (a, why) = advise(AdviseInput {
            issues: 0,
            opened: 0,
            unopened_in_a_row: 0,
            untracked_before_tracking: 8,
            tracking_started: false,
            ..base_input()
        });
        assert_eq!(a, Advice::TooSoon);
        assert!(why.contains('8'));

        // Tracking began after most issues arrived (6 before, 4 after) -> TooSoon.
        let (a, why) = advise(AdviseInput {
            issues: 4,
            opened: 0,
            unopened_in_a_row: 4,
            untracked_before_tracking: 6,
            ..base_input()
        });
        assert_eq!(a, Advice::TooSoon);
        assert!(why.contains("6 of the last 10"));

        // Tracking began before/at half (4 before, 4 after) -> advises Unsubscribe.
        let (a, _) = advise(AdviseInput {
            issues: 4,
            opened: 0,
            unopened_in_a_row: 4,
            untracked_before_tracking: 4,
            ..base_input()
        });
        assert_eq!(a, Advice::Unsubscribe);

        // Low open rate (20%) with >= DROP_MIN_STREAK unopened -> Unsubscribe.
        let (a, why) = advise(AdviseInput {
            issues: 5,
            opened: 1,
            unopened_in_a_row: 4,
            ..base_input()
        });
        assert_eq!(a, Advice::Unsubscribe);
        assert!(why.contains('1') && why.contains('5') && why.contains('4'));

        // Low open rate (10%) BUT just opened the latest issue -> Keep (don't drop right after reading).
        let (a, _) = advise(AdviseInput {
            issues: 10,
            opened: 1,
            unopened_in_a_row: 0,
            ..base_input()
        });
        assert_eq!(a, Advice::Keep);

        // Cold streak (>= 5 unopened in a row) with < 35% overall -> Unsubscribe.
        let (a, why) = advise(AdviseInput {
            issues: 10,
            opened: 3,
            unopened_in_a_row: 5,
            ..base_input()
        });
        assert_eq!(a, Advice::Unsubscribe);
        assert!(why.contains("5") && why.contains("3 of 10"));

        // Vacation streak (5 unopened in a row) on a 90%-opened daily newsletter -> Keep.
        let (a, _) = advise(AdviseInput {
            issues: 50,
            opened: 45,
            unopened_in_a_row: 5,
            ..base_input()
        });
        assert_eq!(a, Advice::Keep);

        // Replied, starred, or kept is NEVER advised away even with 0 of 10 opened.
        for (replied, starred, kept) in [(true, false, false), (false, true, false), (false, false, true)] {
            let (a, _) = advise(AdviseInput {
                replied,
                starred,
                kept,
                ..base_input()
            });
            assert_eq!(a, Advice::Keep);
        }

        // Still sending after unsubscribing -> Mute (never Unsubscribe again).
        let (a, why) = advise(AdviseInput {
            issues: 5,
            opened: 0,
            unopened_in_a_row: 5,
            can_unsubscribe: false,
            already_unsubscribed: true,
            still_sending: true,
            ..base_input()
        });
        assert_eq!(a, Advice::Mute);
        assert!(why.contains("Still sending") && why.contains('5'));

        // Already unsubscribed and stopped -> TooSoon (don't nag again).
        let (a, _) = advise(AdviseInput {
            issues: 5,
            opened: 0,
            unopened_in_a_row: 5,
            can_unsubscribe: false,
            already_unsubscribed: true,
            still_sending: false,
            ..base_input()
        });
        assert_eq!(a, Advice::TooSoon);
    }

    // ---- Store integration tests ----

    #[test]
    fn marked_read_elsewhere_and_never_opened_gives_counts_and_no_advice() {
        let (_dir, mut st) = test_store("marked-read", true);
        seed_tracking_start(&mut st, "acct1", BASE_NOW - 80 * DAY);

        for i in 1..=7 {
            ingest_issue(
                &mut st,
                "acct1",
                &format!("c{i}"),
                &format!("e{i}"),
                "Unread Digest",
                "digest@acme.test",
                "Newsletters",
                BASE_NOW - (8 - i) * 5 * DAY,
                false, // marked read!
                false,
                &["inbox", "all"],
                Some("<https://acme.test/unsub>"),
            );
        }

        let res = st.newsletter_reading(BASE_NOW, 20).expect("reading");
        assert_eq!(res.len(), 1);
        let r = &res[0];
        assert_eq!(r.sender, "digest@acme.test");
        assert_eq!(r.issues, 7);
        assert_eq!(r.opened, 0);
        assert_eq!(r.last_opened_ms, None);
        assert_eq!(r.unopened_in_a_row, 7);
        assert_eq!(r.advice, Advice::TooSoon);
        assert_eq!(r.because, "You opened 0 of the last 7 here. 7 more are marked read, maybe in another app.");
        assert!(r.unsubscribe.is_some());

        // Marked read here, unopened: that is no reading.
        for i in 1..=7 {
            st.db.execute("INSERT INTO write_group(a,created) VALUES('acct1',?1)", [BASE_NOW]).unwrap();
            let op = st.db.last_insert_rowid();
            st.db.execute("INSERT INTO write_job(op,entry,thread,verb,dest,state) VALUES(?1,?2,?3,'flag','','satisfied')", rusqlite::params![op, format!("e{i}"), format!("c{i}")]).unwrap();
            let j = st.db.last_insert_rowid();
            st.db.execute("INSERT INTO write_patch VALUES(?1,'unread',1,0)", [j]).unwrap();
        }
        let r = &st.newsletter_reading(BASE_NOW, 20).expect("reading")[0];
        assert_eq!(r.advice, Advice::Unsubscribe);
        assert_eq!(r.because, "You haven't opened the last 7.");
    }

    /// Nobody is told to leave what they haven't had time for.
    #[test]
    fn too_little_seen_suggests_nothing() {
        // A newsletter's first days, none opened, whatever the counts: too soon, and it says so.
        for days_used in [1, 5, 13] {
            let (a, why) = advise(AdviseInput { issues: 13, unopened_in_a_row: 13, days_used, ..base_input() });
            assert_eq!(a, Advice::TooSoon, "{days_used} days: {why}");
            assert_eq!(why, "You opened 0 of the first 13. That's too soon to say anything by.");
        }
        // Long used, but it came all at once just now, or while the person was away.
        let (a, why) = advise(AdviseInput { issues: 8, unopened_in_a_row: 8, too_new: 8, ..base_input() });
        assert_eq!((a, why.as_str()), (Advice::TooSoon, "Only 8 issues so far, some of them only just here."));
        // Read until a holiday, and nothing since: still theirs.
        let (a, _) = advise(AdviseInput { issues: 30, opened: 9, unopened_in_a_row: 21, too_new: 21, ..base_input() });
        assert_eq!(a, Advice::Keep);
        // Opened from the start is kept from the start.
        let (a, _) = advise(AdviseInput { issues: 5, opened: 4, unopened_in_a_row: 1, days_used: 5, ..base_input() });
        assert_eq!(a, Advice::Keep);
    }

    /// The same from a mailbox: a daily letter joined ten days ago, and one that came for months
    /// but whose reader has only just started here.
    #[test]
    fn a_new_letter_and_a_new_reader_are_told_nothing_yet() {
        let daily = |st: &mut Store, from: &str, days: i64| {
            for i in 0..days {
                ingest_issue(st, "acct1", &format!("{from}-c{i}"), &format!("{from}-e{i}"), "Daily", &format!("{from}@daily.test"), "Newsletters", BASE_NOW - i * DAY - 1_000, true, false, &["inbox", "all"], Some("<https://daily.test/unsub>"));
            }
        };
        let (_dir, mut st) = test_store("new-letter", true);
        seed_tracking_start(&mut st, "acct1", BASE_NOW - 80 * DAY);
        daily(&mut st, "joined", 10);
        daily(&mut st, "ignored", 40);
        let got: Vec<(String, Advice)> = st.newsletter_reading(BASE_NOW, 20).expect("reading").into_iter().map(|r| (r.sender, r.advice)).collect();
        assert!(got.contains(&("joined@daily.test".into(), Advice::TooSoon)), "{got:?}");
        assert!(got.contains(&("ignored@daily.test".into(), Advice::Unsubscribe)), "{got:?}");

        let (_dir, mut st) = test_store("new-reader", true);
        seed_tracking_start(&mut st, "acct1", BASE_NOW - 4 * DAY);
        daily(&mut st, "months", 60);
        daily(&mut st, "brand-new", 4);
        for r in st.newsletter_reading(BASE_NOW, 20).expect("reading") {
            assert_eq!(r.advice, Advice::TooSoon, "{}: {}", r.sender, r.because);
        }
    }

    #[test]
    fn opened_then_archived_is_included_and_kept() {
        let (_dir, mut st) = test_store("opened-archived", true);
        seed_tracking_start(&mut st, "acct1", BASE_NOW - 80 * DAY);

        for i in 1..=5 {
            let ts = BASE_NOW - (6 - i) * 7 * DAY;
            ingest_issue(
                &mut st,
                "acct1",
                &format!("a{i}"),
                &format!("ae{i}"),
                "Good Read",
                "editor@goodread.test",
                "Newsletters",
                ts,
                false,
                false,
                &["all"], // archived: not in inbox, not in Trash/Spam
                Some("<https://goodread.test/unsub>"),
            );
            st.record_conversation_opened("acct1", &format!("a{i}"), ts + 3600_000)
                .expect("open");
        }
        // Also add a Trashed issue and a Spam issue: neither may be counted.
        ingest_issue(
            &mut st,
            "acct1",
            "trash1",
            "te1",
            "Good Read",
            "editor@goodread.test",
            "Newsletters",
            BASE_NOW - DAY,
            true,
            false,
            &["trash"],
            None,
        );
        ingest_issue(
            &mut st,
            "acct1",
            "spam1",
            "se1",
            "Good Read",
            "editor@goodread.test",
            "Newsletters",
            BASE_NOW - DAY,
            true,
            false,
            &["junk"],
            None,
        );

        let res = st.newsletter_reading(BASE_NOW, 20).expect("reading");
        assert_eq!(res.len(), 1);
        let r = &res[0];
        assert_eq!(r.issues, 5);
        assert_eq!(r.opened, 5);
        assert_eq!(r.unopened_in_a_row, 0);
        assert_eq!(r.advice, Advice::Keep);
        assert_eq!(r.because, "You opened 5 of the last 5.");
        assert_eq!(r.last_opened_ms, Some(BASE_NOW - 7 * DAY + 3600_000));
    }

    #[test]
    fn one_issue_only_is_too_soon() {
        let (_dir, mut st) = test_store("one-issue", true);
        seed_tracking_start(&mut st, "acct1", BASE_NOW - 80 * DAY);

        ingest_issue(
            &mut st,
            "acct1",
            "only1",
            "oe1",
            "New Letter",
            "hello@newletter.test",
            "Newsletters",
            BASE_NOW - 3 * DAY,
            true,
            false,
            &["inbox", "all"],
            Some("<https://newletter.test/unsub>"),
        );

        let res = st.newsletter_reading(BASE_NOW, 20).expect("reading");
        assert_eq!(res.len(), 1);
        assert_eq!(res[0].issues, 1);
        assert_eq!(res[0].opened, 0);
        assert_eq!(res[0].advice, Advice::TooSoon);
    }

    #[test]
    fn mixed_case_addresses_merge_into_one_sender() {
        let (_dir, mut st) = test_store("mixed-case", true);
        seed_tracking_start(&mut st, "acct1", BASE_NOW - 80 * DAY);

        let variants = [
            "News@Substack.TEST",
            "news@substack.test",
            "  NEWS@SUBSTACK.Test ",
            "NeWs@SuBsTaCk.TeSt",
        ];
        for (idx, addr) in variants.iter().enumerate() {
            let i = idx as i64 + 1;
            ingest_issue(
                &mut st,
                "acct1",
                &format!("mc{i}"),
                &format!("mce{i}"),
                "Slow Boats",
                addr,
                "Newsletters",
                BASE_NOW - (5 - i) * 6 * DAY,
                true,
                false,
                &["inbox", "all"],
                Some("<https://substack.test/unsub>"),
            );
        }

        let res = st.newsletter_reading(BASE_NOW, 20).expect("reading");
        assert_eq!(res.len(), 1);
        assert_eq!(res[0].sender, "news@substack.test");
        assert_eq!(res[0].issues, 4);
        assert_eq!(res[0].advice, Advice::Unsubscribe);
    }

    #[test]
    fn same_sender_in_two_accounts_stays_separate() {
        let (_dir, mut st) = test_store("two-accounts", true);
        register_account(&mut st, "acct2", "work@example.test", "synthetic");
        seed_tracking_start(&mut st, "acct1", BASE_NOW - 80 * DAY);

        for i in 1..=5 {
            let ts = BASE_NOW - (6 - i) * 5 * DAY;
            // Read in acct1, ignored in acct2.
            ingest_issue(
                &mut st,
                "acct1",
                &format!("a1c{i}"),
                &format!("a1e{i}"),
                "Shared Weekly",
                "weekly@shared.test",
                "Newsletters",
                ts,
                false,
                false,
                &["inbox", "all"],
                Some("<https://shared.test/unsub>"),
            );
            st.record_conversation_opened("acct1", &format!("a1c{i}"), ts + 60_000)
                .expect("open acct1");

            ingest_issue(
                &mut st,
                "acct2",
                &format!("a2c{i}"),
                &format!("a2e{i}"),
                "Shared Weekly",
                "weekly@shared.test",
                "Newsletters",
                ts,
                true,
                false,
                &["inbox", "all"],
                Some("<https://shared.test/unsub>"),
            );
        }

        let res = st.newsletter_reading(BASE_NOW, 20).expect("reading");
        assert_eq!(res.len(), 2);
        let r1 = res.iter().find(|r| r.account == "acct1").expect("acct1");
        let r2 = res.iter().find(|r| r.account == "acct2").expect("acct2");
        assert_eq!(r1.opened, 5);
        assert_eq!(r1.advice, Advice::Keep);
        assert_eq!(r2.opened, 0);
        assert_eq!(r2.advice, Advice::Unsubscribe);
    }

    #[test]
    fn address_in_display_name_is_cleaned_and_grouped_by_endpoint() {
        let (_dir, mut st) = test_store("addr-in-name", true);
        seed_tracking_start(&mut st, "acct1", BASE_NOW - 80 * DAY);

        let names = [
            "Acme Weekly <spoof@fake.test>",
            "\"Acme Weekly\" <news@acme.test>",
            "<news@acme.test>",
            "owner@example.test", // even if display name looks like own address, endpoint is external
        ];
        for (idx, display) in names.iter().enumerate() {
            let i = idx as i64 + 1;
            ingest_issue(
                &mut st,
                "acct1",
                &format!("dn{i}"),
                &format!("dne{i}"),
                display,
                "news@acme.test",
                "Newsletters",
                BASE_NOW - (5 - i) * 5 * DAY,
                true,
                false,
                &["inbox", "all"],
                None,
            );
        }
        // Newest issue has "Acme Weekly <news@acme.test>".
        ingest_issue(
            &mut st,
            "acct1",
            "dn5",
            "dne5",
            "Acme Weekly <news@acme.test>",
            "news@acme.test",
            "Newsletters",
            BASE_NOW - DAY,
            true,
            false,
            &["inbox", "all"],
            None,
        );

        let res = st.newsletter_reading(BASE_NOW, 20).expect("reading");
        assert_eq!(res.len(), 1);
        assert_eq!(res[0].sender, "news@acme.test");
        assert_eq!(res[0].name, "Acme Weekly");
        assert_eq!(res[0].issues, 5);
    }

    #[test]
    fn sender_without_unsubscribe_advises_mute() {
        let (_dir, mut st) = test_store("no-unsub", true);
        seed_tracking_start(&mut st, "acct1", BASE_NOW - 80 * DAY);

        for i in 1..=5 {
            ingest_issue(
                &mut st,
                "acct1",
                &format!("nu{i}"),
                &format!("nue{i}"),
                "No Unsub Club",
                "club@nounsub.test",
                "Newsletters",
                BASE_NOW - (6 - i) * 5 * DAY,
                true,
                false,
                &["inbox", "all"],
                None, // no List-Unsubscribe header
            );
        }

        let res = st.newsletter_reading(BASE_NOW, 20).expect("reading");
        assert_eq!(res.len(), 1);
        assert_eq!(res[0].unsubscribe, None);
        assert_eq!(res[0].advice, Advice::Mute);
        assert_eq!(res[0].because, "You haven't opened the last 5.");
    }

    #[test]
    fn mail_still_arriving_after_unsubscribing_sets_still_sending_and_mutes() {
        let (_dir, mut st) = test_store("still-sending", true);
        seed_tracking_start(&mut st, "acct1", BASE_NOW - 80 * DAY);

        let unsub_at = BASE_NOW - 10 * DAY;
        for i in 1..=4 {
            ingest_issue(
                &mut st,
                "acct1",
                &format!("ss{i}"),
                &format!("sse{i}"),
                "Persistent News",
                "spam@persistent.test",
                "Newsletters",
                BASE_NOW - (25 - i * 3) * DAY,
                true,
                false,
                &["inbox", "all"],
                Some("<https://persistent.test/unsub>"),
            );
        }
        st.unsubscribed("acct1", "sse4", "one-click", unsub_at)
            .expect("record unsubscribed");

        // Issue arrives 4 days after unsubscribing (past the 2-day grace period).
        ingest_issue(
            &mut st,
            "acct1",
            "ss5",
            "sse5",
            "Persistent News",
            "spam@persistent.test",
            "Newsletters",
            unsub_at + 4 * DAY,
            true,
            false,
            &["inbox", "all"],
            Some("<https://persistent.test/unsub>"),
        );

        let res = st.newsletter_reading(BASE_NOW, 20).expect("reading");
        assert_eq!(res.len(), 1);
        let r = &res[0];
        assert!(r.still_sending);
        assert_eq!(r.advice, Advice::Mute);
        assert!(r.because.contains("Still sending"));
        let (_, _, u) = r.unsubscribe.as_ref().expect("unsub info present");
        assert_eq!(u.done_ms, Some(unsub_at));
        assert_eq!(u.done_how.as_deref(), Some("one-click"));
    }

    #[test]
    fn old_profile_without_conversation_viewed_table_does_not_error() {
        let (_dir, mut st) = test_store("old-profile", false);
        st.db
            .execute_batch("DROP TABLE IF EXISTS conversation_viewed; DROP TABLE IF EXISTS sender_signal;")
            .expect("drop adaptive tables");

        for i in 1..=6 {
            ingest_issue(
                &mut st,
                "acct1",
                &format!("old{i}"),
                &format!("olde{i}"),
                "Legacy Digest",
                "legacy@old.test",
                "Newsletters",
                BASE_NOW - (7 - i) * 5 * DAY,
                false,
                false,
                &["inbox", "all"],
                Some("<https://old.test/unsub>"),
            );
        }

        let res = st.newsletter_reading(BASE_NOW, 20).expect("must not error");
        assert_eq!(res.len(), 1);
        let r = &res[0];
        assert_eq!(r.sender, "legacy@old.test");
        assert_eq!(r.issues, 0);
        assert_eq!(r.opened, 0);
        assert_eq!(r.advice, Advice::TooSoon);
        assert!(r.per_month > 1.9 && r.per_month < 2.1);
    }

    #[test]
    fn clock_going_backwards_never_panics_or_misadvises() {
        let (_dir, mut st) = test_store("clock-backwards", true);
        // Recorded open and issues happened at BASE_NOW .. BASE_NOW - 20d.
        seed_tracking_start(&mut st, "acct1", BASE_NOW - 10 * DAY);
        for i in 1..=5 {
            ingest_issue(
                &mut st,
                "acct1",
                &format!("cb{i}"),
                &format!("cbe{i}"),
                "Clock News",
                "clock@time.test",
                "Newsletters",
                BASE_NOW - (6 - i) * 2 * DAY,
                true,
                false,
                &["inbox", "all"],
                Some("<https://time.test/unsub>"),
            );
        }

        // Case 1: now_ms jumped backwards 30 days (before tracking_start and before all issues).
        let res1 = st
            .newsletter_reading(BASE_NOW - 30 * DAY, 20)
            .expect("clock back 30d");
        assert_eq!(res1.len(), 1);
        assert!(res1[0].per_month.is_finite() && res1[0].per_month >= 0.0);

        // Case 2: now_ms jumped backwards to tiny epoch value (smaller than 90 days).
        let res2 = st.newsletter_reading(1_000, 20).expect("clock near epoch");
        assert_eq!(res2.len(), 1);
        assert!(res2[0].per_month.is_finite() && res2[0].per_month >= 0.0);

        // Case 3: tracking_start is in the future relative to issues (clock was ahead when opened).
        let (_dir2, mut st2) = test_store("clock-future-open", true);
        seed_tracking_start(&mut st2, "acct1", BASE_NOW + 30 * DAY);
        for i in 1..=5 {
            ingest_issue(
                &mut st2,
                "acct1",
                &format!("cf{i}"),
                &format!("cfe{i}"),
                "Clock News",
                "clock@time.test",
                "Newsletters",
                BASE_NOW - i * DAY,
                true,
                false,
                &["inbox", "all"],
                Some("<https://time.test/unsub>"),
            );
        }
        let res3 = st2.newsletter_reading(BASE_NOW, 20).expect("future open");
        assert_eq!(res3.len(), 1);
        assert_eq!(res3[0].issues, 0);
        assert_eq!(res3[0].advice, Advice::TooSoon);
        assert!(res3[0].per_month.is_finite() && res3[0].per_month >= 0.0);
    }

    #[test]
    fn tracking_started_mid_window_ignores_older_issues_and_respects_majority() {
        let (_dir, mut st) = test_store("mid-window", true);
        // Tracking began 30 days ago.
        let track_start = BASE_NOW - 30 * DAY;
        seed_tracking_start(&mut st, "acct1", track_start);

        // Sender A: 6 issues BEFORE tracking began, 4 AFTER -> most arrived before tracking -> TooSoon.
        for i in 1..=6 {
            ingest_issue(
                &mut st,
                "acct1",
                &format!("sa-old-{i}"),
                &format!("sae-old-{i}"),
                "Old Heavy",
                "oldheavy@news.test",
                "Newsletters",
                track_start - i * 5 * DAY,
                false,
                false,
                &["all"],
                Some("<https://oldheavy.test/unsub>"),
            );
        }
        for i in 1..=4 {
            ingest_issue(
                &mut st,
                "acct1",
                &format!("sa-new-{i}"),
                &format!("sae-new-{i}"),
                "Old Heavy",
                "oldheavy@news.test",
                "Newsletters",
                track_start + i * 5 * DAY,
                true,
                false,
                &["inbox", "all"],
                Some("<https://oldheavy.test/unsub>"),
            );
        }

        // Sender B: 2 issues BEFORE tracking began, 5 AFTER -> most arrived after tracking -> Unsubscribe.
        for i in 1..=2 {
            ingest_issue(
                &mut st,
                "acct1",
                &format!("sb-old-{i}"),
                &format!("sbe-old-{i}"),
                "New Heavy",
                "newheavy@news.test",
                "Newsletters",
                track_start - i * 5 * DAY,
                false,
                false,
                &["all"],
                Some("<https://newheavy.test/unsub>"),
            );
        }
        for i in 1..=5 {
            ingest_issue(
                &mut st,
                "acct1",
                &format!("sb-new-{i}"),
                &format!("sbe-new-{i}"),
                "New Heavy",
                "newheavy@news.test",
                "Newsletters",
                track_start + i * 5 * DAY,
                true,
                false,
                &["inbox", "all"],
                Some("<https://newheavy.test/unsub>"),
            );
        }

        let res = st.newsletter_reading(BASE_NOW, 20).expect("reading");
        assert_eq!(res.len(), 2);
        let ra = res.iter().find(|r| r.sender == "oldheavy@news.test").expect("A");
        let rb = res.iter().find(|r| r.sender == "newheavy@news.test").expect("B");
        assert_eq!(ra.since_ms, track_start);
        assert_eq!(ra.issues, 4);
        assert_eq!(ra.advice, Advice::TooSoon);

        assert_eq!(rb.since_ms, track_start);
        assert_eq!(rb.issues, 5);
        assert_eq!(rb.opened, 0);
        assert_eq!(rb.advice, Advice::Unsubscribe);
        assert_eq!(rb.because, "You haven't opened the last 5.");
    }

    #[test]
    fn replied_starred_kept_and_triage_override_are_respected() {
        let (_dir, mut st) = test_store("protected", true);
        seed_tracking_start(&mut st, "acct1", BASE_NOW - 80 * DAY);

        // 1. Starred sender (0 opens, 1 starred).
        for i in 1..=5 {
            ingest_issue(
                &mut st,
                "acct1",
                &format!("st{i}"),
                &format!("ste{i}"),
                "Starred News",
                "star@news.test",
                "Newsletters",
                BASE_NOW - (6 - i) * 5 * DAY,
                true,
                i == 2,
                &["inbox", "all"],
                Some("<https://star.test/unsub>"),
            );
        }

        // 2. Kept sender (`sender_choice = 'keep'`, 0 opens).
        for i in 1..=5 {
            ingest_issue(
                &mut st,
                "acct1",
                &format!("kp{i}"),
                &format!("kpe{i}"),
                "Kept News",
                "kept@news.test",
                "Newsletters",
                BASE_NOW - (6 - i) * 5 * DAY,
                true,
                false,
                &["inbox", "all"],
                Some("<https://kept.test/unsub>"),
            );
        }
        st.set_sender_choice("acct1", "kept@news.test", Some(SenderChoiceKind::Keep), BASE_NOW)
            .expect("keep");

        // 3. Replied sender (person sent an entry in one of the conversations).
        for i in 1..=5 {
            ingest_issue(
                &mut st,
                "acct1",
                &format!("rp{i}"),
                &format!("rpe{i}"),
                "Replied News",
                "replied@news.test",
                "Newsletters",
                BASE_NOW - (6 - i) * 5 * DAY,
                true,
                false,
                &["inbox", "all"],
                Some("<https://replied.test/unsub>"),
            );
        }
        ingest_issue(
            &mut st,
            "acct1",
            "rp5",
            "rpe5-reply",
            "Test Owner",
            "owner@example.test",
            "Newsletters",
            BASE_NOW - 4 * DAY,
            false,
            false,
            &["all"],
            None,
        );

        // 4. Conversation triaged into Newsletters by `thread_triage`, and one moved OUT by override.
        ingest_issue(
            &mut st,
            "acct1",
            "tr1",
            "tre1",
            "Triaged News",
            "triaged@news.test",
            "People",
            BASE_NOW - 2 * DAY,
            true,
            false,
            &["all"], // archived!
            None,
        );
        st.put_thread_triage(
            &crate::triage::TriageRecord {
                account: "acct1".into(),
                conversation: "tr1".into(),
                job: AplosJob::Read,
                bucket: SidebarBucket::Newsletters,
                section: None,
                treatment: inbox_api::Treatment::Full,
                state: TriageState::Ready,
                decided_by: DecidedBy::Decisions,
                confidence: 0.9,
                sure: true,
                ..Default::default()
            },
            None,
            BASE_NOW,
        )
        .expect("put triage");

        ingest_issue(
            &mut st,
            "acct1",
            "ov1",
            "ove1",
            "Moved Out",
            "movedout@news.test",
            "Newsletters",
            BASE_NOW - 2 * DAY,
            true,
            false,
            &["inbox", "all"],
            None,
        );
        st.set_triage_override(
            &TriageFeedback {
                thread_key: Key::new("acct1", "ov1"),
                bucket: Some(SidebarBucket::Home),
                section: Some(HomeSection::NeedsYou),
                treatment: None,
                remember_sender: false,
            },
            BASE_NOW,
        )
        .expect("override out");

        let res = st.newsletter_reading(BASE_NOW, 20).expect("reading");
        assert!(res.iter().all(|r| r.sender != "movedout@news.test"));
        assert!(res.iter().any(|r| r.sender == "triaged@news.test"));
        for addr in ["star@news.test", "kept@news.test", "replied@news.test"] {
            let r = res.iter().find(|r| r.sender == addr).expect(addr);
            assert_eq!(r.advice, Advice::Keep, "{addr} must never be advised away");
        }
    }

    #[test]
    #[ignore = "performance benchmark: 5,000 issues from 300 senders"]
    fn bench_5000_issues_300_senders() {
        let (_dir, mut st) = test_store("bench-5000", true);
        let track_start = BASE_NOW - 85 * DAY;
        seed_tracking_start(&mut st, "acct1", track_start);

        let total_issues = 5_000_usize;
        let num_senders = 300_usize;
        let tx = st.db.transaction().expect("tx");
        {
            let mut ins_conv = tx
                .prepare("INSERT INTO conversations(a,id,title,last_ms,category,team) VALUES('acct1',?1,?2,?3,'Newsletters',0)")
                .expect("prep conv");
            let mut ins_entry = tx
                .prepare("INSERT INTO entries(a,id,conversation,author,endpoint,date_ms,preview,unread,starred) VALUES('acct1',?1,?2,?3,?4,?5,'preview',?6,0)")
                .expect("prep entry");
            let mut ins_mem = tx
                .prepare("INSERT INTO memberships(a,entry,box) VALUES('acct1',?1,?2)")
                .expect("prep mem");
            let mut ins_hdr = tx
                .prepare("INSERT INTO compose_headers(a,entry,mid,refs,reply_to,subject,delivery_addresses,unsub,unsub_post) VALUES('acct1',?1,?2,'','','[]','[]',?3,1)")
                .expect("prep hdr");
            let mut ins_view = tx
                .prepare("INSERT INTO conversation_viewed(a,conversation,opened_ms) VALUES('acct1',?1,?2)")
                .expect("prep view");

            for i in 0..total_issues {
                let s_idx = i % num_senders;
                let conv = format!("bc-{i}");
                let entry = format!("be-{i}");
                let author = format!("Newsletter {s_idx}");
                let addr = format!("news{s_idx}@pub{}.test", s_idx % 50);
                // Spread across the last 80 days.
                let date_ms = BASE_NOW - ((i % 80) as i64 + 1) * DAY + (i as i64) * 1000;
                let unread = i % 3 != 0;
                let box_id = if i % 2 == 0 { "acct1:inbox" } else { "acct1:all" };

                ins_conv
                    .execute(rusqlite::params![&conv, format!("Issue {i}"), date_ms])
                    .expect("conv");
                ins_entry
                    .execute(rusqlite::params![&entry, &conv, &author, &addr, date_ms, unread])
                    .expect("entry");
                ins_mem.execute(rusqlite::params![&entry, box_id]).expect("mem");
                if s_idx % 5 != 0 {
                    ins_hdr
                        .execute(rusqlite::params![
                            &entry,
                            format!("<{entry}@pub.test>"),
                            format!("<https://pub{}.test/unsub/{s_idx}>", s_idx % 50)
                        ])
                        .expect("hdr");
                }
                // Open ~40% of senders frequently, ~60% rarely/never.
                if s_idx < 120 && i % 2 == 0 {
                    ins_view
                        .execute(rusqlite::params![&conv, date_ms + 3_600_000])
                        .expect("view");
                }
            }
        }
        tx.commit().expect("commit");
        st.refresh_projection().expect("publish");

        // Warm statement cache once, then measure 5 runs.
        let warm = st.newsletter_reading(BASE_NOW, 500).expect("warm");
        assert_eq!(warm.len(), num_senders);

        let mut times_ms = Vec::new();
        for _ in 0..5 {
            let t0 = Instant::now();
            let got = st.newsletter_reading(BASE_NOW, 500).expect("bench");
            let dt = t0.elapsed();
            assert_eq!(got.len(), num_senders);
            times_ms.push(dt.as_secs_f64() * 1000.0);
        }
        times_ms.sort_by(f64::total_cmp);
        let median = times_ms[times_ms.len() / 2];
        println!(
            "newsletter_reading(5,000 issues, 300 senders): median={median:.2} ms, runs={times_ms:.2?}"
        );
    }
}
