//! On-device adaptive sender triage: captures interactive user signals per sender, computes
//! time-decayed Beta-Binomial engagement scores (with non-freemail domain backoff), and produces
//! explainable, dismissible split recommendations with zero LLMs and zero network calls.
use crate::{Error, Result, Store};
use inbox_api::{
    BehaviorSignal, Recommendation, RecommendationAction, RecommendationKind, SenderChoiceKind,
    SenderInsight, Unsubscribe, parse_recommendation_id, recommendation_id,
};
use inbox_source::Signals;
use rusqlite::{OptionalExtension, params};
use std::collections::{BTreeSet, HashMap};

/// Weak neutral Beta(alpha_0, beta_0) prior centered at 0.50 (total pseudo-count = 3.0).
pub const PRIOR_ALPHA: f64 = 1.5;
pub const PRIOR_BETA: f64 = 1.5;
/// Exponential recency half-life: 45 days in milliseconds.
pub const HALF_LIFE_MS: f64 = 45.0 * 86_400_000.0;

/// Event weights calibrated to non-LLM email triage signal strength (Gmail Priority Inbox style).
pub const W_OPENED: f64 = 1.0;
pub const W_REPLIED: f64 = 3.0;
pub const W_STARRED: f64 = 2.0;
pub const W_ARCHIVED_UNOPENED: f64 = 1.5;
pub const W_DELETED_UNOPENED: f64 = 2.0;
pub const W_MOVED_IMPORTANT: f64 = 2.0;
pub const W_MOVED_LOWER: f64 = 1.5;

/// Hierarchical empirical-Bayes domain fallback parameters (non-freemail domains only).
pub const SENDER_SPARSE_THRESHOLD: f64 = 3.0;
pub const DOMAIN_FALLBACK_MIN_SAMPLES: f64 = 3.0;
pub const DOMAIN_FALLBACK_MAX_WEIGHT: f64 = 2.0;

/// Recommendation trigger thresholds.
pub const DEMOTE_MIN_UNOPENED: u32 = 3;
pub const DEMOTE_MAX_P_ENGAGE: f64 = 0.25;
pub const DEMOTE_MAX_OPEN_RATE: f64 = 0.20;
pub const UNSUB_MIN_DELETED_UNOPENED: u32 = 3;

pub const PROMOTE_MIN_P_ENGAGE: f64 = 0.72;
pub const PROMOTE_MIN_OPENS: u32 = 3;

/// Dismissal cooldown: 90 days, plus require at least 3 new events after cooldown expires.
pub const DISMISS_COOLDOWN_MS: i64 = 90 * 86_400_000;
pub const DISMISS_NEW_EVENTS_AFTER_COOLDOWN: u32 = 3;

/// Shared consumer/freemail domains that must never pool behavioral stats across senders.
const FREEMAIL_DOMAINS: &[&str] = &[
    "gmail.com",
    "googlemail.com",
    "yahoo.com",
    "ymail.com",
    "outlook.com",
    "hotmail.com",
    "live.com",
    "msn.com",
    "icloud.com",
    "me.com",
    "mac.com",
    "proton.me",
    "protonmail.com",
    "pm.me",
    "fastmail.com",
    "fastmail.fm",
    "aol.com",
    "hey.com",
    "gmx.com",
    "gmx.net",
    "zoho.com",
    "yandex.com",
    "mail.com",
    "comcast.net",
    "verizon.net",
    "att.net",
];

/// Extract normalized `(sender, domain)` from a raw address string.
pub fn normalize_sender(address: &str) -> Option<(String, String)> {
    let sender = address.trim().to_ascii_lowercase();
    let domain = {
        let (local, domain) = sender.rsplit_once('@')?;
        let local = local.trim();
        let domain = domain.trim();
        if local.is_empty() || domain.is_empty() || !domain.contains('.') {
            return None;
        }
        domain.to_owned()
    };
    Some((sender, domain))
}

/// Whether a domain is a shared consumer email provider whose senders should not be pooled.
pub fn is_freemail_domain(domain: &str) -> bool {
    let d = domain.trim().to_ascii_lowercase();
    FREEMAIL_DOMAINS.contains(&d.as_str())
}

/// Exponential recency decay factor in `(0, 1]` for elapsed time `dt_ms` with 45-day half-life.
pub fn decay_factor(dt_ms: i64) -> f64 {
    if dt_ms <= 0 {
        return 1.0;
    }
    0.5_f64.powf(dt_ms as f64 / HALF_LIFE_MS)
}

/// Decayed Beta-Binomial posterior score: returns `(p_engage, effective_samples, confidence, domain_fallback_used)`.
pub fn score_sender(
    pos_weight: f64,
    neg_weight: f64,
    last_event_ms: i64,
    now_ms: i64,
    domain_prior: Option<(f64, f64)>,
) -> (f64, f64, f64, bool) {
    let decay = if last_event_ms > 0 {
        decay_factor(now_ms.saturating_sub(last_event_ms))
    } else {
        1.0
    };
    let pos_now = (pos_weight * decay).max(0.0);
    let neg_now = (neg_weight * decay).max(0.0);
    let n_eff = pos_now + neg_now;

    let (alpha_prior, beta_prior, domain_used) = match domain_prior {
        Some((dom_p, dom_n_eff))
            if n_eff < SENDER_SPARSE_THRESHOLD && dom_n_eff >= DOMAIN_FALLBACK_MIN_SAMPLES =>
        {
            let k_dom = (dom_n_eff * 0.25).min(DOMAIN_FALLBACK_MAX_WEIGHT);
            let p = dom_p.clamp(0.0, 1.0);
            (PRIOR_ALPHA + k_dom * p, PRIOR_BETA + k_dom * (1.0 - p), true)
        }
        _ => (PRIOR_ALPHA, PRIOR_BETA, false),
    };

    let denom = alpha_prior + beta_prior + n_eff;
    let p_engage = if denom > 0.0 {
        ((alpha_prior + pos_now) / denom).clamp(0.0, 1.0)
    } else {
        0.5
    };
    let confidence = if n_eff > 0.0 {
        (n_eff / (n_eff + PRIOR_ALPHA + PRIOR_BETA)).clamp(0.0, 1.0)
    } else {
        0.0
    };
    (p_engage, n_eff, confidence, domain_used)
}

/// Map a filing/conversation bundle name to its split id ("important", "feed", or "other").
pub fn bundle_to_split(bundle: &str) -> &'static str {
    match bundle {
        "People" => "important",
        "Newsletters" => "feed",
        _ => "other",
    }
}

fn split_label(split: &str) -> &'static str {
    match split {
        "important" => "Important",
        "feed" => "Feed",
        _ => "Other",
    }
}

/// Stored row in `sender_signal`.
#[derive(Clone, Debug)]
struct SignalRow {
    account: String,
    sender: String,
    domain: String,
    opened: u32,
    replied: u32,
    archived_unopened: u32,
    deleted_unopened: u32,
    starred_or_pinned: u32,
    moved_split: u32,
    pos_weight: f64,
    neg_weight: f64,
    last_event_ms: i64,
}

impl SignalRow {
    fn total_events(&self) -> u32 {
        self.opened
            .saturating_add(self.replied)
            .saturating_add(self.archived_unopened)
            .saturating_add(self.deleted_unopened)
            .saturating_add(self.starred_or_pinned)
            .saturating_add(self.moved_split)
    }
}

/// Where a sender's mail goes now: their newest message, the name on it, and its split.
struct Placement {
    entry: String,
    name: String,
    split: &'static str,
}

/// The way a sender's own signals say their mail should move, before any mail is read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Turn {
    /// Out of Important.
    Demote,
    /// Into Important.
    Promote,
}

impl Turn {
    /// `None` for a sender no suggestion can be made for, wherever their mail goes now.
    fn of(r: &SignalRow, p_engage: f64) -> Option<Self> {
        let unopened = r.archived_unopened.saturating_add(r.deleted_unopened);
        let denom = r.opened.saturating_add(unopened);
        let open_rate = if denom > 0 {
            f64::from(r.opened) / f64::from(denom)
        } else {
            0.0
        };
        if unopened >= DEMOTE_MIN_UNOPENED
            && p_engage <= DEMOTE_MAX_P_ENGAGE
            && r.replied == 0
            && r.starred_or_pinned == 0
            && open_rate <= DEMOTE_MAX_OPEN_RATE
        {
            return Some(Self::Demote);
        }
        let positive_actions = r.opened.saturating_add(r.starred_or_pinned);
        let mostly_positive =
            unopened == 0 || r.opened.saturating_add(r.replied) >= unopened.saturating_mul(3);
        (p_engage >= PROMOTE_MIN_P_ENGAGE
            && (r.replied >= 1 || positive_actions >= PROMOTE_MIN_OPENS)
            && mostly_positive)
            .then_some(Self::Promote)
    }
}

/// A sender whose signals pass, still to be checked against where their mail goes.
struct Candidate<'r> {
    row: &'r SignalRow,
    turn: Turn,
    p_engage: f64,
    confidence: f64,
    strength: f64,
}

/// How many of a sender's newest messages are looked at for a way to unsubscribe.
const NEWEST: usize = 10;

/// Every message from the senders in ?1 (a JSON list), in every account. No index holds the
/// sender, so this reads each message once, however many senders are asked about: ask for all of
/// them together. In file order, which is cheaper than an index when every row is read anyway.
const MESSAGES_FROM: &str = "SELECT a,lower(trim(endpoint)),date_ms,row_id FROM entries NOT INDEXED \
     WHERE lower(trim(endpoint)) IN (SELECT value FROM json_each(?1))";
/// The same within the account ?2, without reading the others.
const MESSAGES_FROM_IN: &str = "SELECT a,lower(trim(endpoint)),date_ms,row_id FROM entries \
     WHERE a=?2 AND lower(trim(endpoint)) IN (SELECT value FROM json_each(?1))";

/// Snapshot taken before an interactive archive/trash action so signals are only recorded once
/// the action actually commits.
#[derive(Clone, Debug)]
pub struct UnopenedTarget {
    pub account: String,
    pub sender: String,
}

impl Store {
    pub fn init_adaptive(&self) -> Result<()> {
        self.db.execute_batch(
            "CREATE TABLE IF NOT EXISTS sender_signal(\
                a TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,\
                sender TEXT NOT NULL,\
                domain TEXT NOT NULL,\
                opened INTEGER NOT NULL DEFAULT 0,\
                replied INTEGER NOT NULL DEFAULT 0,\
                archived_unopened INTEGER NOT NULL DEFAULT 0,\
                deleted_unopened INTEGER NOT NULL DEFAULT 0,\
                starred_or_pinned INTEGER NOT NULL DEFAULT 0,\
                moved_split INTEGER NOT NULL DEFAULT 0,\
                pos_weight REAL NOT NULL DEFAULT 0.0,\
                neg_weight REAL NOT NULL DEFAULT 0.0,\
                last_event_ms INTEGER NOT NULL DEFAULT 0,\
                first_event_ms INTEGER NOT NULL DEFAULT 0,\
                PRIMARY KEY(a, sender)\
            ) WITHOUT ROWID;\
            CREATE INDEX IF NOT EXISTS sender_signal_domain ON sender_signal(a, domain);\
            CREATE TABLE IF NOT EXISTS conversation_viewed(\
                a TEXT NOT NULL,\
                conversation TEXT NOT NULL,\
                opened_ms INTEGER NOT NULL DEFAULT 0,\
                replied_ms INTEGER,\
                starred_ms INTEGER,\
                PRIMARY KEY(a, conversation),\
                FOREIGN KEY(a, conversation) REFERENCES conversations(a, id) ON DELETE CASCADE\
            ) WITHOUT ROWID;\
            CREATE TABLE IF NOT EXISTS adaptive_dismissal(\
                a TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,\
                sender TEXT NOT NULL,\
                kind TEXT NOT NULL,\
                dismissed_ms INTEGER NOT NULL,\
                until_ms INTEGER NOT NULL,\
                events_at_dismiss INTEGER NOT NULL DEFAULT 0,\
                PRIMARY KEY(a, sender, kind)\
            ) WITHOUT ROWID;",
        )?;
        Ok(())
    }

    fn has_adaptive_tables(&self) -> Result<bool> {
        Ok(self
            .db
            .prepare_cached(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='sender_signal')",
            )?
            .query_row([], |r| r.get(0))?)
    }

    /// Primary external sender of a conversation: newest non-owner entry's `(sender, last_ms)`.
    fn primary_external_sender(&self, a: &str, conversation: &str) -> Result<Option<(String, i64)>> {
        let mut own = BTreeSet::new();
        for addr in self.own_addresses(a)? {
            let addr = addr.trim().to_ascii_lowercase();
            if !addr.is_empty() {
                own.insert(addr);
            }
        }
        let last_ms: Option<i64> = self
            .db
            .prepare_cached("SELECT last_ms FROM conversations WHERE a=?1 AND id=?2")?
            .query_row(params![a, conversation], |r| r.get(0))
            .optional()?;
        let Some(last_ms) = last_ms else {
            return Ok(None);
        };
        let mut st = self.db.prepare_cached(
            "SELECT author, endpoint FROM entries WHERE a=?1 AND conversation=?2 AND endpoint IS NOT NULL ORDER BY date_ms DESC, row_id DESC LIMIT 64",
        )?;
        let rows = st
            .query_map(params![a, conversation], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for (author, endpoint) in rows {
            let trimmed = endpoint.trim().to_ascii_lowercase();
            if trimmed.is_empty() {
                continue;
            }
            if own.contains(&trimmed) && !crate::text::relayed(&author) {
                continue;
            }
            if let Some((sender, _)) = normalize_sender(&trimmed) {
                return Ok(Some((sender, last_ms)));
            }
        }
        Ok(None)
    }

    /// Whether a conversation is currently unread (accounting for pending writes and local edits).
    fn conversation_is_unread(&self, a: &str, conversation: &str) -> Result<bool> {
        let has_slots: bool = self
            .db
            .prepare_cached(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='scope_slot')",
            )?
            .query_row([], |r| r.get(0))?;
        if has_slots {
            let slot_u: Option<i64> = self
                .db
                .prepare_cached(
                    "SELECT max(u) FROM scope_slot WHERE scope IN ('@inboxes','@live') AND a=?1 AND id=?2",
                )?
                .query_row(params![a, conversation], |r| r.get(0))
                .optional()?
                .flatten();
            if let Some(u) = slot_u {
                return Ok(u > 0);
            }
        }
        let u: Option<i64> = self
            .db
            .prepare_cached(
                "SELECT max(unread) FROM entries WHERE a=?1 AND conversation=?2",
            )?
            .query_row(params![a, conversation], |r| r.get(0))
            .optional()?
            .flatten();
        Ok(u.unwrap_or(0) > 0)
    }

    /// Apply one behavioral event to `sender_signal` with lazy exponential recency decay.
    pub fn record_sender_signal(
        &self,
        a: &str,
        sender: &str,
        signal: BehaviorSignal,
        pos_delta: f64,
        neg_delta: f64,
        now_ms: i64,
    ) -> Result<()> {
        if !self.has_adaptive_tables()? {
            return Ok(());
        }
        let Some((sender, domain)) = normalize_sender(sender) else {
            return Ok(());
        };
        struct ExistingSignal {
            opened: u32,
            replied: u32,
            archived_unopened: u32,
            deleted_unopened: u32,
            starred_or_pinned: u32,
            moved_split: u32,
            pos_w: f64,
            neg_w: f64,
            last_ms: i64,
            first_ms: i64,
        }
        let existing = self
            .db
            .prepare_cached(
                "SELECT opened,replied,archived_unopened,deleted_unopened,starred_or_pinned,moved_split,pos_weight,neg_weight,last_event_ms,first_event_ms \
                 FROM sender_signal WHERE a=?1 AND sender=?2",
            )?
            .query_row(params![a, &sender], |r| {
                Ok(ExistingSignal {
                    opened: r.get(0)?,
                    replied: r.get(1)?,
                    archived_unopened: r.get(2)?,
                    deleted_unopened: r.get(3)?,
                    starred_or_pinned: r.get(4)?,
                    moved_split: r.get(5)?,
                    pos_w: r.get(6)?,
                    neg_w: r.get(7)?,
                    last_ms: r.get(8)?,
                    first_ms: r.get(9)?,
                })
            })
            .optional()?;
        let ExistingSignal {
            mut opened,
            mut replied,
            mut archived_unopened,
            mut deleted_unopened,
            mut starred_or_pinned,
            mut moved_split,
            pos_w,
            neg_w,
            last_ms,
            first_ms,
        } = existing.unwrap_or(ExistingSignal {
            opened: 0,
            replied: 0,
            archived_unopened: 0,
            deleted_unopened: 0,
            starred_or_pinned: 0,
            moved_split: 0,
            pos_w: 0.0,
            neg_w: 0.0,
            last_ms: 0,
            first_ms: now_ms,
        });

        let decay = if last_ms > 0 {
            decay_factor(now_ms.saturating_sub(last_ms))
        } else {
            1.0
        };
        let new_pos = (pos_w * decay + pos_delta).max(0.0);
        let new_neg = (neg_w * decay + neg_delta).max(0.0);
        let new_last = last_ms.max(now_ms);
        let new_first = if first_ms > 0 { first_ms.min(now_ms) } else { now_ms };

        match signal {
            BehaviorSignal::Opened => opened = opened.saturating_add(1),
            BehaviorSignal::Replied => replied = replied.saturating_add(1),
            BehaviorSignal::ArchivedUnopened => {
                archived_unopened = archived_unopened.saturating_add(1)
            }
            BehaviorSignal::DeletedUnopened => {
                deleted_unopened = deleted_unopened.saturating_add(1)
            }
            BehaviorSignal::StarredOrPinned => {
                starred_or_pinned = starred_or_pinned.saturating_add(1)
            }
            BehaviorSignal::MovedSplit => moved_split = moved_split.saturating_add(1),
        }

        self.db.prepare_cached(
            "INSERT INTO sender_signal(a,sender,domain,opened,replied,archived_unopened,deleted_unopened,starred_or_pinned,moved_split,pos_weight,neg_weight,last_event_ms,first_event_ms) \
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13) \
             ON CONFLICT(a,sender) DO UPDATE SET \
               domain=excluded.domain, opened=excluded.opened, replied=excluded.replied, \
               archived_unopened=excluded.archived_unopened, deleted_unopened=excluded.deleted_unopened, \
               starred_or_pinned=excluded.starred_or_pinned, moved_split=excluded.moved_split, \
               pos_weight=excluded.pos_weight, neg_weight=excluded.neg_weight, \
               last_event_ms=excluded.last_event_ms, first_event_ms=excluded.first_event_ms",
        )?.execute(params![
            a,
            &sender,
            &domain,
            opened,
            replied,
            archived_unopened,
            deleted_unopened,
            starred_or_pinned,
            moved_split,
            new_pos,
            new_neg,
            new_last,
            new_first,
        ])?;
        Ok(())
    }

    /// Record an interactive conversation open (deduplicated per thread state `last_ms`).
    pub fn record_conversation_opened(
        &self,
        a: &str,
        conversation: &str,
        now_ms: i64,
    ) -> Result<bool> {
        if !self.has_adaptive_tables()? {
            return Ok(false);
        }
        let Some((sender, last_ms)) = self.primary_external_sender(a, conversation)? else {
            return Ok(false);
        };
        let prev_opened: Option<i64> = self
            .db
            .prepare_cached("SELECT opened_ms FROM conversation_viewed WHERE a=?1 AND conversation=?2")?
            .query_row(params![a, conversation], |r| r.get(0))
            .optional()?;
        if prev_opened.is_some_and(|t| t >= last_ms && t > 0) {
            return Ok(false);
        }
        let mark = now_ms.max(last_ms).max(1);
        self.db.prepare_cached(
            "INSERT INTO conversation_viewed(a,conversation,opened_ms) VALUES(?1,?2,?3) \
             ON CONFLICT(a,conversation) DO UPDATE SET opened_ms=max(opened_ms, excluded.opened_ms)",
        )?.execute(params![a, conversation, mark])?;
        self.record_sender_signal(a, &sender, BehaviorSignal::Opened, W_OPENED, 0.0, now_ms)?;
        Ok(true)
    }

    /// Record an interactive reply sent in a conversation (deduplicated per thread state `last_ms`).
    pub fn record_conversation_replied(
        &self,
        a: &str,
        conversation: &str,
        now_ms: i64,
    ) -> Result<bool> {
        if !self.has_adaptive_tables()? {
            return Ok(false);
        }
        let Some((sender, last_ms)) = self.primary_external_sender(a, conversation)? else {
            return Ok(false);
        };
        let prev_replied: Option<i64> = self
            .db
            .prepare_cached("SELECT replied_ms FROM conversation_viewed WHERE a=?1 AND conversation=?2")?
            .query_row(params![a, conversation], |r| r.get(0))
            .optional()?
            .flatten();
        if prev_replied.is_some_and(|t| t >= last_ms && t > 0) {
            return Ok(false);
        }
        let mark = now_ms.max(last_ms).max(1);
        self.db.prepare_cached(
            "INSERT INTO conversation_viewed(a,conversation,opened_ms,replied_ms) VALUES(?1,?2,?3,?3) \
             ON CONFLICT(a,conversation) DO UPDATE SET opened_ms=max(opened_ms, excluded.opened_ms), replied_ms=max(coalesce(replied_ms,0), excluded.replied_ms)",
        )?.execute(params![a, conversation, mark])?;
        self.record_sender_signal(a, &sender, BehaviorSignal::Replied, W_REPLIED, 0.0, now_ms)?;
        Ok(true)
    }

    /// Record an interactive star/pin action on a conversation (deduplicated per thread state).
    pub fn record_conversation_starred(
        &self,
        a: &str,
        conversation: &str,
        now_ms: i64,
    ) -> Result<bool> {
        if !self.has_adaptive_tables()? {
            return Ok(false);
        }
        let Some((sender, last_ms)) = self.primary_external_sender(a, conversation)? else {
            return Ok(false);
        };
        let prev_starred: Option<i64> = self
            .db
            .prepare_cached("SELECT starred_ms FROM conversation_viewed WHERE a=?1 AND conversation=?2")?
            .query_row(params![a, conversation], |r| r.get(0))
            .optional()?
            .flatten();
        if prev_starred.is_some_and(|t| t >= last_ms && t > 0) {
            return Ok(false);
        }
        let mark = now_ms.max(last_ms).max(1);
        self.db.prepare_cached(
            "INSERT INTO conversation_viewed(a,conversation,opened_ms,starred_ms) VALUES(?1,?2,0,?3) \
             ON CONFLICT(a,conversation) DO UPDATE SET starred_ms=max(coalesce(starred_ms,0), excluded.starred_ms)",
        )?.execute(params![a, conversation, mark])?;
        self.record_sender_signal(
            a,
            &sender,
            BehaviorSignal::StarredOrPinned,
            W_STARRED,
            0.0,
            now_ms,
        )?;
        Ok(true)
    }

    /// Inspect a conversation BEFORE an interactive Archive or Trash command.
    /// Returns `Some(UnopenedTarget)` iff the conversation is currently unread, has never been
    /// opened at its current `last_ms`, and comes from an external sender.
    pub fn unopened_unread_target(
        &self,
        a: &str,
        conversation: &str,
    ) -> Result<Option<UnopenedTarget>> {
        if !self.has_adaptive_tables()? {
            return Ok(None);
        }
        if !self.conversation_is_unread(a, conversation)? {
            return Ok(None);
        }
        let Some((sender, last_ms)) = self.primary_external_sender(a, conversation)? else {
            return Ok(None);
        };
        let opened_ms: Option<i64> = self
            .db
            .prepare_cached("SELECT opened_ms FROM conversation_viewed WHERE a=?1 AND conversation=?2")?
            .query_row(params![a, conversation], |r| r.get(0))
            .optional()?;
        if opened_ms.is_some_and(|t| t >= last_ms && t > 0) {
            return Ok(None);
        }
        Ok(Some(UnopenedTarget {
            account: a.to_owned(),
            sender,
        }))
    }

    /// Commit an unopened archive/delete signal after the action succeeded.
    pub fn record_unopened_dismissal(
        &self,
        target: &UnopenedTarget,
        deleted: bool,
        now_ms: i64,
    ) -> Result<()> {
        let (signal, neg) = if deleted {
            (BehaviorSignal::DeletedUnopened, W_DELETED_UNOPENED)
        } else {
            (BehaviorSignal::ArchivedUnopened, W_ARCHIVED_UNOPENED)
        };
        self.record_sender_signal(&target.account, &target.sender, signal, 0.0, neg, now_ms)
    }

    /// Record an explicit user split move (Important / Feed / Other).
    pub fn record_sender_split_move(
        &self,
        a: &str,
        sender: &str,
        choice: SenderChoiceKind,
        now_ms: i64,
    ) -> Result<()> {
        let (pos, neg) = match choice {
            SenderChoiceKind::Important => (W_MOVED_IMPORTANT, 0.0),
            SenderChoiceKind::Feed | SenderChoiceKind::Other => (0.0, W_MOVED_LOWER),
            _ => return Ok(()),
        };
        self.record_sender_signal(a, sender, BehaviorSignal::MovedSplit, pos, neg, now_ms)
    }

    /// Newest unsubscribable message from `(a, sender)` that has not already been unsubscribed.
    pub fn sender_unsubscribe(
        &self,
        a: &str,
        sender: &str,
    ) -> Result<Option<(String, String, Unsubscribe)>> {
        let sender = sender.trim().to_ascii_lowercase();
        let newest = self
            .db
            .prepare_cached(
                "SELECT row_id FROM entries WHERE a=?1 AND lower(trim(endpoint))=?2 ORDER BY date_ms DESC, row_id DESC LIMIT 10",
            )?
            .query_map(params![a, &sender], |r| r.get(0))?
            .collect::<rusqlite::Result<Vec<i64>>>()?;
        self.unsubscribe_among(a, &newest)
    }

    /// The first of these messages that can be unsubscribed from and hasn't been.
    fn unsubscribe_among(
        &self,
        a: &str,
        newest: &[i64],
    ) -> Result<Option<(String, String, Unsubscribe)>> {
        for row_id in newest {
            let Some((entry, conv)) = self
                .db
                .prepare_cached("SELECT id,conversation FROM entries WHERE row_id=?1")?
                .query_row([row_id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
                .optional()?
            else {
                continue;
            };
            if let Some(u) = self.unsubscribe(a, &entry)?
                && u.done_ms.is_none()
            {
                return Ok(Some((entry, conv, u)));
            }
        }
        Ok(None)
    }

    /// Each of these senders' newest messages in their account (`row_id`, newest first, at most
    /// `NEWEST`), in the order asked. One pass over the mail for all of them, and none when
    /// there is nobody to ask about.
    fn newest_messages(&self, senders: &[&SignalRow]) -> Result<Vec<Vec<i64>>> {
        let mut wanted: HashMap<&str, HashMap<&str, usize>> = HashMap::new();
        for (at, r) in senders.iter().enumerate() {
            wanted.entry(&r.account).or_default().insert(&r.sender, at);
        }
        let mut found: Vec<Vec<(i64, i64)>> = vec![vec![]; senders.len()];
        let mut keep = |rows: &mut rusqlite::Rows<'_>| -> Result<()> {
            while let Some(r) = rows.next()? {
                // The same address may write to an account where nothing is asked about it.
                let (Ok(a), Ok(sender)) = (r.get_ref(0)?.as_str(), r.get_ref(1)?.as_str()) else {
                    continue;
                };
                let Some(&at) = wanted.get(a).and_then(|of| of.get(sender)) else {
                    continue;
                };
                let message: (i64, i64) = (r.get(2)?, r.get(3)?);
                let place = found[at].partition_point(|kept| *kept > message);
                if place < NEWEST {
                    found[at].insert(place, message);
                    found[at].truncate(NEWEST);
                }
            }
            Ok(())
        };
        let accounts: usize = self
            .db
            .prepare_cached("SELECT count(*) FROM accounts")?
            .query_row([], |r| r.get(0))?;
        if !wanted.is_empty() && wanted.len() >= accounts {
            let names: BTreeSet<&str> = wanted.values().flat_map(|of| of.keys().copied()).collect();
            let names = serde_json::json!(names).to_string();
            keep(&mut self.db.prepare_cached(MESSAGES_FROM)?.query([names])?)?;
        } else {
            for (a, of) in &wanted {
                let names = serde_json::json!(of.keys().collect::<Vec<_>>()).to_string();
                keep(&mut self.db.prepare_cached(MESSAGES_FROM_IN)?.query([names.as_str(), *a])?)?;
            }
        }
        Ok(found
            .into_iter()
            .map(|of| of.into_iter().map(|(_, row_id)| row_id).collect())
            .collect())
    }

    /// Where the sender's mail goes, by their newest message (also after it was archived out of
    /// Inbox). `None` when they have no mail here.
    fn sender_placement(&self, sender: &str, newest: &[i64]) -> Result<Option<Placement>> {
        let Some(row_id) = newest.first() else {
            return Ok(None);
        };
        Ok(self
            .db
            .prepare_cached(
                "SELECT e.id, e.author, \
                 coalesce((SELECT f.bundle FROM filing f WHERE (f.a,f.id)=(c.a,c.id)), c.category) \
                 FROM entries e JOIN conversations c ON (c.a,c.id)=(e.a,e.conversation) \
                 WHERE e.row_id=?1",
            )?
            .query_row([row_id], |r| {
                let author: String = r.get(1)?;
                let name = author.trim();
                Ok(Placement {
                    entry: r.get(0)?,
                    name: if name.is_empty() { sender } else { name }.to_owned(),
                    split: bundle_to_split(&r.get::<_, String>(2)?),
                })
            })
            .optional()?)
    }

    /// Whether a message's own headers mark it as sent to a list or in bulk.
    fn sent_to_many(&self, a: &str, entry: &str) -> Result<bool> {
        let has_signals: bool = self
            .db
            .prepare_cached(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='mail_signals')",
            )?
            .query_row([], |r| r.get(0))?;
        if !has_signals {
            return Ok(false);
        }
        let sig = self
            .db
            .prepare_cached("SELECT bits FROM mail_signals WHERE a=?1 AND entry=?2")?
            .query_row(params![a, entry], |r| r.get::<_, i64>(0))
            .optional()?
            .map(Signals::from_bits)
            .unwrap_or_default();
        Ok(sig.list || sig.unsubscribe || sig.bulk || sig.campaign)
    }

    fn load_signal_rows(&self, account: Option<&str>) -> Result<Vec<SignalRow>> {
        if !self.has_adaptive_tables()? {
            return Ok(vec![]);
        }
        let mut st = self.db.prepare_cached(
            "SELECT a,sender,domain,opened,replied,archived_unopened,deleted_unopened,starred_or_pinned,moved_split,pos_weight,neg_weight,last_event_ms \
             FROM sender_signal WHERE (?1 IS NULL OR a=?1)",
        )?;
        let rows = st
            .query_map([account], |r| {
                Ok(SignalRow {
                    account: r.get(0)?,
                    sender: r.get(1)?,
                    domain: r.get(2)?,
                    opened: r.get(3)?,
                    replied: r.get(4)?,
                    archived_unopened: r.get(5)?,
                    deleted_unopened: r.get(6)?,
                    starred_or_pinned: r.get(7)?,
                    moved_split: r.get(8)?,
                    pos_weight: r.get(9)?,
                    neg_weight: r.get(10)?,
                    last_event_ms: r.get(11)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// Aggregate time-decayed `(pos_sum, neg_sum)` per `(account, domain)` for non-freemail domains.
    fn domain_aggregates(rows: &[SignalRow], now_ms: i64) -> HashMap<(String, String), (f64, f64)> {
        let mut agg: HashMap<(String, String), (f64, f64)> = HashMap::new();
        for r in rows {
            if is_freemail_domain(&r.domain) {
                continue;
            }
            let d = if r.last_event_ms > 0 {
                decay_factor(now_ms.saturating_sub(r.last_event_ms))
            } else {
                1.0
            };
            let entry = agg.entry((r.account.clone(), r.domain.clone())).or_default();
            entry.0 += (r.pos_weight * d).max(0.0);
            entry.1 += (r.neg_weight * d).max(0.0);
        }
        agg
    }

    fn domain_prior_for(
        agg: &HashMap<(String, String), (f64, f64)>,
        r: &SignalRow,
        now_ms: i64,
    ) -> Option<(f64, f64)> {
        if is_freemail_domain(&r.domain) {
            return None;
        }
        let &(tot_pos, tot_neg) = agg.get(&(r.account.clone(), r.domain.clone()))?;
        let d = if r.last_event_ms > 0 {
            decay_factor(now_ms.saturating_sub(r.last_event_ms))
        } else {
            1.0
        };
        // Exclude this sender's own contribution so the domain prior represents sibling senders.
        let other_pos = (tot_pos - (r.pos_weight * d).max(0.0)).max(0.0);
        let other_neg = (tot_neg - (r.neg_weight * d).max(0.0)).max(0.0);
        let n_eff = other_pos + other_neg;
        if n_eff < DOMAIN_FALLBACK_MIN_SAMPLES {
            return None;
        }
        let p = (PRIOR_ALPHA + other_pos) / (PRIOR_ALPHA + PRIOR_BETA + n_eff);
        Some((p, n_eff))
    }

    /// Return learned per-sender engagement insights with transparent explanations.
    pub fn sender_insights(
        &self,
        account: Option<&str>,
        sender_filter: Option<&str>,
        limit: usize,
        now_ms: i64,
    ) -> Result<Vec<SenderInsight>> {
        let rows = self.load_signal_rows(account)?;
        if rows.is_empty() {
            return Ok(vec![]);
        }
        let agg = Self::domain_aggregates(&rows, now_ms);
        let needle = sender_filter
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty());
        let has_choice: bool = self
            .db
            .prepare_cached(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='sender_choice')",
            )?
            .query_row([], |r| r.get(0))?;

        // The order needs no mail, so only the senders that are answered are looked up.
        let mut scored = Vec::new();
        for r in &rows {
            if let Some(ref f) = needle
                && !r.sender.contains(f.as_str())
                && !r.domain.contains(f.as_str())
            {
                continue;
            }
            let dom_prior = Self::domain_prior_for(&agg, r, now_ms);
            let score =
                score_sender(r.pos_weight, r.neg_weight, r.last_event_ms, now_ms, dom_prior);
            scored.push((score, r));
        }
        scored.sort_by(|((_, nx, ..), x), ((_, ny, ..), y)| {
            ny.total_cmp(nx)
                .then(y.last_event_ms.cmp(&x.last_event_ms))
                .then_with(|| x.sender.cmp(&y.sender))
        });
        scored.truncate(limit.clamp(1, 200));
        let newest = self.newest_messages(&scored.iter().map(|&(_, r)| r).collect::<Vec<_>>())?;

        let mut out = Vec::with_capacity(scored.len());
        for ((score, r), messages) in scored.into_iter().zip(&newest) {
            let (p_engage, effective_samples, confidence, domain_fallback_used) = score;
            let (name, current_split) = match self.sender_placement(&r.sender, messages)? {
                Some(p) => (p.name, Some(p.split.to_owned())),
                None => (r.sender.clone(), None),
            };
            let choice = if has_choice {
                self.sender_choice(&r.account, &r.sender)?
            } else {
                None
            };
            let why = explain_insight(r, p_engage, domain_fallback_used);
            out.push(SenderInsight {
                account: r.account.clone(),
                sender: r.sender.clone(),
                domain: r.domain.clone(),
                name,
                current_split,
                choice,
                opened: r.opened,
                replied: r.replied,
                archived_unopened: r.archived_unopened,
                deleted_unopened: r.deleted_unopened,
                starred_or_pinned: r.starred_or_pinned,
                moved_split: r.moved_split,
                p_engage,
                effective_samples,
                confidence,
                domain_fallback_used,
                last_event_ms: r.last_event_ms,
                why,
            });
        }
        Ok(out)
    }

    /// Whether `(a, sender, kind)` is currently suppressed by a prior dismissal.
    fn is_dismissed(
        &self,
        a: &str,
        sender: &str,
        kind: RecommendationKind,
        total_events: u32,
        now_ms: i64,
    ) -> Result<bool> {
        let row: Option<(i64, u32)> = self
            .db
            .prepare_cached(
                "SELECT until_ms, events_at_dismiss FROM adaptive_dismissal WHERE a=?1 AND sender=?2 AND kind=?3",
            )?
            .query_row(params![a, sender, kind.as_str()], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .optional()?;
        let Some((until_ms, events_at_dismiss)) = row else {
            return Ok(false);
        };
        if now_ms < until_ms {
            return Ok(true);
        }
        Ok(total_events < events_at_dismiss.saturating_add(DISMISS_NEW_EVENTS_AFTER_COOLDOWN))
    }

    /// Generate prioritized, explainable, non-dismissed recommendations from local behavior.
    pub fn recommendations(
        &self,
        account: Option<&str>,
        limit: usize,
        now_ms: i64,
    ) -> Result<Vec<Recommendation>> {
        let rows = self.load_signal_rows(account)?;
        if rows.is_empty() {
            return Ok(vec![]);
        }
        let agg = Self::domain_aggregates(&rows, now_ms);
        let has_choice: bool = self
            .db
            .prepare_cached(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='sender_choice')",
            )?
            .query_row([], |r| r.get(0))?;
        let has_blocked: bool = self
            .db
            .prepare_cached(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='blocked_sender')",
            )?
            .query_row([], |r| r.get(0))?;

        // Everything that needs no mail comes first: most senders end here.
        let mut candidates: Vec<Candidate<'_>> = Vec::new();
        for r in &rows {
            let dom_prior = Self::domain_prior_for(&agg, r, now_ms);
            let (p_engage, _n_eff, confidence, _dom_used) =
                score_sender(r.pos_weight, r.neg_weight, r.last_event_ms, now_ms, dom_prior);
            let Some(turn) = Turn::of(r, p_engage) else {
                continue;
            };
            if has_blocked {
                let blocked: bool = self
                    .db
                    .prepare_cached("SELECT EXISTS(SELECT 1 FROM blocked_sender WHERE address=?1)")?
                    .query_row([&r.sender], |x| x.get(0))?;
                if blocked {
                    continue;
                }
            }
            if has_choice {
                let choice = self.sender_choice(&r.account, &r.sender)?;
                if matches!(
                    choice,
                    Some(
                        SenderChoiceKind::Important
                            | SenderChoiceKind::Feed
                            | SenderChoiceKind::Other
                            | SenderChoiceKind::No
                    )
                ) {
                    continue;
                }
            }
            if turn == Turn::Promote
                && self.is_dismissed(
                    &r.account,
                    &r.sender,
                    RecommendationKind::PromoteToImportant,
                    r.total_events(),
                    now_ms,
                )?
            {
                continue;
            }
            candidates.push(Candidate {
                row: r,
                turn,
                p_engage,
                confidence,
                strength: confidence * (p_engage - 0.5).abs(),
            });
        }
        // The order needs no mail either, so the looking stops once `limit` are found.
        candidates.sort_by(|x, y| {
            y.strength
                .total_cmp(&x.strength)
                .then(y.row.last_event_ms.cmp(&x.row.last_event_ms))
                .then_with(|| x.row.sender.cmp(&y.row.sender))
        });
        let newest = self.newest_messages(&candidates.iter().map(|c| c.row).collect::<Vec<_>>())?;

        let limit = limit.clamp(1, 100);
        let mut out: Vec<Recommendation> = Vec::new();
        for (candidate, messages) in candidates.into_iter().zip(&newest) {
            if out.len() == limit {
                break;
            }
            let Candidate { row: r, turn, p_engage, confidence, .. } = candidate;
            let Some(placed) = self.sender_placement(&r.sender, messages)? else {
                continue;
            };
            let important = placed.split == "important";
            match turn {
                Turn::Demote if important => {
                    let unsubscribe = self.unsubscribe_among(&r.account, messages)?;
                    let has_unsub = unsubscribe.is_some();
                    let kind = if r.deleted_unopened >= UNSUB_MIN_DELETED_UNOPENED && has_unsub {
                        RecommendationKind::UnsubscribeCandidate
                    } else if has_unsub || self.sent_to_many(&r.account, &placed.entry)? {
                        RecommendationKind::DemoteToFeed
                    } else {
                        RecommendationKind::DemoteToOther
                    };
                    if self.is_dismissed(&r.account, &r.sender, kind, r.total_events(), now_ms)? {
                        continue;
                    }
                    let (suggested_split, mut actions) = match kind {
                        RecommendationKind::DemoteToFeed => (
                            "feed",
                            vec![
                                RecommendationAction::MoveToFeed,
                                RecommendationAction::MoveToOther,
                            ],
                        ),
                        RecommendationKind::DemoteToOther => (
                            "other",
                            vec![
                                RecommendationAction::MoveToOther,
                                RecommendationAction::MoveToFeed,
                            ],
                        ),
                        RecommendationKind::UnsubscribeCandidate => (
                            "other",
                            vec![
                                RecommendationAction::Unsubscribe,
                                RecommendationAction::MoveToOther,
                                RecommendationAction::MoveToFeed,
                            ],
                        ),
                        RecommendationKind::PromoteToImportant => unreachable!(),
                    };
                    if has_unsub && !actions.contains(&RecommendationAction::Unsubscribe) {
                        actions.push(RecommendationAction::Unsubscribe);
                    }
                    actions.push(RecommendationAction::Keep);
                    let reason = demote_reason(&placed.name, r, kind);
                    out.push(Recommendation {
                        id: recommendation_id(kind, &r.account, &r.sender),
                        account: r.account.clone(),
                        sender: r.sender.clone(),
                        name: placed.name,
                        kind,
                        current_split: placed.split.to_owned(),
                        suggested_split: suggested_split.to_owned(),
                        reason,
                        actions,
                        p_engage,
                        confidence,
                        opened: r.opened,
                        replied: r.replied,
                        archived_unopened: r.archived_unopened,
                        deleted_unopened: r.deleted_unopened,
                        starred_or_pinned: r.starred_or_pinned,
                        last_event_ms: r.last_event_ms,
                        unsubscribe,
                    });
                }
                Turn::Promote if !important => {
                    let kind = RecommendationKind::PromoteToImportant;
                    let reason = promote_reason(&placed.name, placed.split, r);
                    out.push(Recommendation {
                        id: recommendation_id(kind, &r.account, &r.sender),
                        account: r.account.clone(),
                        sender: r.sender.clone(),
                        name: placed.name,
                        kind,
                        current_split: placed.split.to_owned(),
                        suggested_split: "important".to_owned(),
                        reason,
                        actions: vec![RecommendationAction::MoveToImportant],
                        p_engage,
                        confidence,
                        opened: r.opened,
                        replied: r.replied,
                        archived_unopened: r.archived_unopened,
                        deleted_unopened: r.deleted_unopened,
                        starred_or_pinned: r.starred_or_pinned,
                        last_event_ms: r.last_event_ms,
                        unsubscribe: self.unsubscribe_among(&r.account, messages)?,
                    });
                }
                _ => {}
            }
        }
        Ok(out)
    }

    /// Record a dismissal cooldown for a recommendation so Crypt does not repeat it.
    pub fn dismiss_recommendation(&self, id: &str, now_ms: i64) -> Result<()> {
        let Some((kind, account, sender)) = parse_recommendation_id(id) else {
            return Err(Error::Invalid("invalid recommendation id"));
        };
        if !self.has_adaptive_tables()? {
            return Ok(());
        }
        let sender = sender.trim().to_ascii_lowercase();
        let total: u32 = self
            .db
            .prepare_cached(
                "SELECT opened+replied+archived_unopened+deleted_unopened+starred_or_pinned+moved_split \
                 FROM sender_signal WHERE a=?1 AND sender=?2",
            )?
            .query_row(params![account, &sender], |r| r.get(0))
            .optional()?
            .unwrap_or(0);
        let until_ms = now_ms.saturating_add(DISMISS_COOLDOWN_MS);
        self.db.prepare_cached(
            "INSERT INTO adaptive_dismissal(a,sender,kind,dismissed_ms,until_ms,events_at_dismiss) \
             VALUES(?1,?2,?3,?4,?5,?6) \
             ON CONFLICT(a,sender,kind) DO UPDATE SET \
               dismissed_ms=excluded.dismissed_ms, until_ms=excluded.until_ms, events_at_dismiss=excluded.events_at_dismiss",
        )?.execute(params![account, &sender, kind.as_str(), now_ms, until_ms, total])?;
        Ok(())
    }
}

fn plural(n: u32, singular: &str) -> String {
    if n == 1 {
        format!("1 {singular}")
    } else {
        format!("{n} {singular}s")
    }
}

fn demote_reason(name: &str, r: &SignalRow, kind: RecommendationKind) -> String {
    let behavior = match (r.archived_unopened, r.deleted_unopened) {
        (a, 0) => format!("You archived {} from {name} without opening them.", plural(a, "email")),
        (0, d) => format!("You deleted {} from {name} without opening them.", plural(d, "email")),
        (a, d) => format!(
            "You archived {} and deleted {} from {name} without opening them.",
            plural(a, "email"),
            plural(d, "email"),
        ),
    };
    let ask = match kind {
        RecommendationKind::DemoteToFeed => "Move future mail to Feed?",
        RecommendationKind::DemoteToOther => "Move future mail to Other?",
        RecommendationKind::UnsubscribeCandidate => "Unsubscribe or move future mail to Other?",
        RecommendationKind::PromoteToImportant => "Move future mail to Important?",
    };
    format!("{behavior} {ask}")
}

fn promote_reason(name: &str, current_split: &str, r: &SignalRow) -> String {
    let place = split_label(current_split);
    let behavior = if r.replied >= 1 && r.opened >= 1 {
        format!(
            "You opened {} and replied to {name} in {place}.",
            plural(r.opened, "email")
        )
    } else if r.replied >= 1 {
        format!("You replied to {name} in {place}.")
    } else if r.starred_or_pinned >= 1 && r.opened >= 1 {
        format!(
            "You opened {} and starred mail from {name} in {place}.",
            plural(r.opened, "email")
        )
    } else {
        format!(
            "You opened {} from {name} in {place}.",
            plural(r.opened, "email")
        )
    };
    format!("{behavior} Move future mail to Important?")
}

fn explain_insight(r: &SignalRow, p_engage: f64, domain_fallback: bool) -> String {
    let mut parts = Vec::new();
    if r.replied > 0 {
        parts.push(format!("{} replied", r.replied));
    }
    if r.opened > 0 {
        parts.push(format!("{} opened", r.opened));
    }
    if r.starred_or_pinned > 0 {
        parts.push(format!("{} starred", r.starred_or_pinned));
    }
    if r.archived_unopened > 0 {
        parts.push(format!("{} archived unopened", r.archived_unopened));
    }
    if r.deleted_unopened > 0 {
        parts.push(format!("{} deleted unopened", r.deleted_unopened));
    }
    if r.moved_split > 0 {
        parts.push(format!("{} split moves", r.moved_split));
    }
    let summary = if parts.is_empty() {
        "no signals yet".to_owned()
    } else {
        parts.join(", ")
    };
    let pct = (p_engage * 100.0).round() as u32;
    if domain_fallback {
        format!("{pct}% engagement ({summary}; domain prior blended)")
    } else {
        format!("{pct}% engagement ({summary})")
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::Store;
    use inbox_source as s;
    use std::path::PathBuf;

    struct Profile(PathBuf);
    impl Profile {
        fn new(name: &str) -> Self {
            let stamp = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos());
            Self(std::env::temp_dir().join(format!(
                "inbox-adaptive-{name}-{}-{stamp}",
                std::process::id()
            )))
        }
    }
    impl Drop for Profile {
        fn drop(&mut self) {
            let _gone = std::fs::remove_dir_all(&self.0);
        }
    }

    fn test_store(name: &str) -> (Profile, Store) {
        let dir = Profile::new(name);
        let mut st = Store::create(&dir.0, None, true).expect("create");
        st.init_credentials().expect("creds");
        st.init_google().expect("google");
        st.init_outbox().expect("outbox");
        st.init_submissions().expect("submissions");
        st.init_attachments().expect("attachments");
        st.init_search().expect("search");
        st.enable_projection(0).expect("projection");
        let d = s::Discovery {
            account: "acct1".into(),
            name: "Personal".into(),
            source_kind: "google".into(),
            identity: s::Actor {
                name: "Test Owner".into(),
                endpoint: Some("owner@example.test".into()),
            },
            mark_hue: 0.5,
            filing: s::Filing::Labels,
            capabilities: vec![(s::Feature::Archive, s::Support::Native)],
            stream: "main".into(),
            collections: vec![
                s::Collection {
                    key: "acct1:inbox".into(),
                    name: "Inbox".into(),
                    role: s::Role::Inbox,
                },
                s::Collection {
                    key: "acct1:all".into(),
                    name: "All Mail".into(),
                    role: s::Role::All,
                },
                s::Collection {
                    key: "acct1:trash".into(),
                    name: "Trash".into(),
                    role: s::Role::Trash,
                },
            ],
            label_colors: vec![],
        };
        st.register(&d).expect("register");
        (dir, st)
    }

    #[allow(clippy::too_many_arguments)]
    fn ingest_mail(
        st: &mut Store,
        conv: &str,
        entry: &str,
        from_name: &str,
        from_addr: &str,
        category: &str,
        date_ms: i64,
        unread: bool,
        unsub: Option<&str>,
    ) {
        let page = s::ChangePage {
            changes: vec![
                s::Change::Conversation(s::Conversation {
                    key: conv.into(),
                    title: format!("Subject {conv}"),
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
                    preview: "Hello".into(),
                    unread,
                    starred: false,
                    collections: vec!["acct1:inbox".into()],
                    parts: vec![],
                    quoted: None,
                    invite: None,
                }),
            ],
            end: s::PageEnd::Complete("1".into()),
        };
        st.ingest("acct1", "main", page).expect("ingest");
        if let Some(hdr) = unsub {
            st.remember_headers(
                "acct1",
                entry,
                &s::MailHeaders {
                    unsubscribe: Some(hdr.into()),
                    unsubscribe_post: true,
                    bcc: vec![],
                    delivery_addresses: Default::default(),
                    mid: format!("<{entry}@acme.test>"),
                    refs: vec![],
                    reply_to: vec![],
                    subject: format!("Subject {conv}"),
                    signals: s::Signals { known: true, ..Default::default() },
                    authenticated: None,
                },
            )
            .expect("unsub header");
        }
    }

    #[test]
    fn beta_binomial_scoring_decay_and_domain_backoff() {
        let now = 1_780_000_000_000_i64;
        let (p0, n0, c0, used0) = score_sender(0.0, 0.0, 0, now, None);
        assert!((p0 - 0.5).abs() < 1e-6);
        assert_eq!(n0, 0.0);
        assert_eq!(c0, 0.0);
        assert!(!used0);

        // 4 archived unopened => W- = 6.0 => p = 1.5 / 9.0 = 0.1667.
        let (p_neg, n_neg, c_neg, _) =
            score_sender(0.0, 4.0 * W_ARCHIVED_UNOPENED, now, now, None);
        assert!((p_neg - (1.5 / 9.0)).abs() < 1e-6);
        assert!((n_neg - 6.0).abs() < 1e-6);
        assert!(p_neg <= DEMOTE_MAX_P_ENGAGE);
        assert!(c_neg > 0.6);

        // 4 opens + 1 reply => W+ = 7.0 => p = 8.5 / 10.0 = 0.85.
        let (p_pos, _, _, _) = score_sender(4.0 * W_OPENED + W_REPLIED, 0.0, now, now, None);
        assert!((p_pos - 0.85).abs() < 1e-6);
        assert!(p_pos >= PROMOTE_MIN_P_ENGAGE);

        // 45-day half-life halves effective weights cleanly.
        let later = now + HALF_LIFE_MS as i64;
        let (_, n_half, _, _) = score_sender(0.0, 6.0, now, later, None);
        assert!((n_half - 3.0).abs() < 1e-6);

        // Non-freemail domain backoff nudges sparse sender towards domain prior.
        let (p_dom, _, _, used) = score_sender(0.0, 0.0, 0, now, Some((0.15, 8.0)));
        assert!(used);
        assert!(p_dom < 0.40);
        assert!(is_freemail_domain("gmail.com"));
        assert!(!is_freemail_domain("company.example"));
    }

    #[test]
    fn four_unopened_archives_demote_refile_and_dismiss() {
        let (_dir, mut st) = test_store("demote");
        let now = inbox_api::LocalClock::now().now_ms;
        for i in 1..=4 {
            ingest_mail(
                &mut st,
                &format!("c{i}"),
                &format!("e{i}"),
                "Acme Digest",
                "digest@acme.test",
                "People",
                now - (5 - i) * 60_000,
                true,
                Some("<https://acme.test/unsub>"),
            );
            let target = st
                .unopened_unread_target("acct1", &format!("c{i}"))
                .expect("snapshot")
                .expect("unread and unopened");
            st.record_unopened_dismissal(&target, false, now - (5 - i) * 60_000)
                .expect("record");
        }

        let recs = st.recommendations(Some("acct1"), 10, now).expect("recs");
        assert_eq!(recs.len(), 1);
        let rec = &recs[0];
        assert_eq!(rec.kind, RecommendationKind::DemoteToFeed);
        assert_eq!(rec.archived_unopened, 4);
        assert_eq!(rec.opened, 0);
        assert!(
            rec.reason
                .contains("You archived 4 emails from Acme Digest without opening them.")
        );
        assert!(rec.actions.contains(&RecommendationAction::MoveToFeed));
        assert!(rec.actions.contains(&RecommendationAction::MoveToOther));
        assert!(rec.actions.contains(&RecommendationAction::Unsubscribe));

        // Dismissing suppresses cleanly.
        st.dismiss_recommendation(&rec.id, now).expect("dismiss");
        assert!(
            st.recommendations(Some("acct1"), 10, now + 1000)
                .expect("after dismiss")
                .is_empty()
        );

        // Accepting MoveToFeed updates sender_choice and routes a future arrival out of Important.
        st.set_sender_choice("acct1", "digest@acme.test", Some(SenderChoiceKind::Feed), now)
            .expect("choice");
        st.refile_sender("acct1", "digest@acme.test")
            .expect("refile");
        ingest_mail(
            &mut st,
            "c5",
            "e5",
            "Acme Digest",
            "digest@acme.test",
            "People",
            now + 10_000,
            true,
            None,
        );
        let bundle: String = st
            .db
            .query_row(
                "SELECT bundle FROM filing WHERE a='acct1' AND id='c5'",
                [],
                |r| r.get(0),
            )
            .expect("filed");
        assert_eq!(bundle, "Newsletters");
    }

    #[test]
    fn four_opens_and_reply_in_other_promote_to_important() {
        let (_dir, mut st) = test_store("promote");
        let now = inbox_api::LocalClock::now().now_ms;
        for i in 1..=4 {
            ingest_mail(
                &mut st,
                &format!("o{i}"),
                &format!("oe{i}"),
                "Founder Updates",
                "updates@startup.test",
                "Notifications",
                now - (5 - i) * 60_000,
                true,
                None,
            );
            st.db
                .execute(
                    "INSERT OR REPLACE INTO filing(a,id,bundle,basis) VALUES('acct1',?1,'Notifications','sent by a program')",
                    [format!("o{i}")],
                )
                .expect("force other");
            assert!(
                st.record_conversation_opened("acct1", &format!("o{i}"), now - (5 - i) * 60_000)
                    .expect("open")
            );
            // Re-opening same unchanged thread does not double-count.
            assert!(
                !st.record_conversation_opened(
                    "acct1",
                    &format!("o{i}"),
                    now - (5 - i) * 60_000 + 500
                )
                .expect("reopen")
            );
        }
        assert!(
            st.record_conversation_replied("acct1", "o4", now)
                .expect("reply")
        );

        let recs = st.recommendations(Some("acct1"), 10, now).expect("recs");
        assert_eq!(recs.len(), 1);
        let rec = &recs[0];
        assert_eq!(rec.kind, RecommendationKind::PromoteToImportant);
        assert_eq!(rec.current_split, "other");
        assert_eq!(rec.suggested_split, "important");
        assert_eq!(rec.opened, 4);
        assert_eq!(rec.replied, 1);
        assert!(
            rec.reason
                .contains("You opened 4 emails and replied to Founder Updates in Other.")
        );

        // Accepting MoveToImportant routes future mail to Important (People).
        st.set_sender_choice(
            "acct1",
            "updates@startup.test",
            Some(SenderChoiceKind::Important),
            now,
        )
        .expect("choice");
        st.refile_sender("acct1", "updates@startup.test")
            .expect("refile");
        ingest_mail(
            &mut st,
            "o5",
            "oe5",
            "Founder Updates",
            "updates@startup.test",
            "Notifications",
            now + 10_000,
            true,
            None,
        );
        let bundle: String = st
            .db
            .query_row(
                "SELECT bundle FROM filing WHERE a='acct1' AND id='o5'",
                [],
                |r| r.get(0),
            )
            .expect("filed");
        assert_eq!(bundle, "People");
    }

    #[test]
    fn opened_then_archived_does_not_count_as_unopened() {
        let (_dir, mut st) = test_store("opened");
        let now = inbox_api::LocalClock::now().now_ms;
        ingest_mail(
            &mut st,
            "v1",
            "ve1",
            "Alice",
            "alice@team.test",
            "People",
            now - 10_000,
            true,
            None,
        );
        assert!(
            st.record_conversation_opened("acct1", "v1", now)
                .expect("open")
        );
        assert!(
            st.unopened_unread_target("acct1", "v1")
                .expect("snapshot")
                .is_none()
        );
    }

    #[test]
    fn shape_fingerprint_matches_schema_26_and_allows_schema_25_reader() {
        let (_dir, st) = test_store("shape");
        st.check_shape().expect("shape valid");
        assert_eq!(crate::SCHEMA, 29);
        assert_eq!(crate::MIN_READER, 24);
        assert!(crate::readable(26, Some(24)));
        assert!(crate::readable(27, Some(24)));
        assert!(crate::readable(28, Some(24)));
        // A schema-25 binary runs `(1..=25).contains(&v) || v > 25 && min.is_some_and(|m| m <= 25)`.
        const { assert!(crate::SCHEMA >= 26 && crate::MIN_READER <= 25) };
    }

    /// How suggestions read the mail before: these two, for each sender.
    const ONE_SENDER: &str = "SELECT e.id, e.author, \
         coalesce((SELECT f.bundle FROM filing f WHERE (f.a,f.id)=(c.a,c.id)), c.category) \
         FROM entries e JOIN conversations c ON (c.a,c.id)=(e.a,e.conversation) \
         WHERE e.a=?1 AND lower(trim(e.endpoint))=?2 \
         ORDER BY e.date_ms DESC, e.row_id DESC LIMIT 1";
    const ONE_SENDER_UNSUBSCRIBE: &str = "SELECT id, conversation FROM entries WHERE a=?1 AND lower(trim(endpoint))=?2 ORDER BY date_ms DESC, row_id DESC LIMIT 10";

    type FoundUnsubscribe = Option<(String, String, Unsubscribe)>;

    /// One sender's `(name, split, listish, unsubscribe)`, as it was looked up before.
    fn context_before(st: &Store, a: &str, sender: &str) -> Option<(String, String, bool, FoundUnsubscribe)> {
        let (entry, author, bundle): (String, String, String) = st
            .db
            .prepare_cached(ONE_SENDER)
            .expect("context")
            .query_row(params![a, sender], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .optional()
            .expect("context row")?;
        let sig = st
            .db
            .query_row("SELECT bits FROM mail_signals WHERE a=?1 AND entry=?2", params![a, &entry], |r| r.get::<_, i64>(0))
            .optional()
            .expect("signals")
            .map(Signals::from_bits)
            .unwrap_or_default();
        let messages: Vec<(String, String)> = st
            .db
            .prepare_cached(ONE_SENDER_UNSUBSCRIBE)
            .expect("messages")
            .query_map(params![a, sender], |r| Ok((r.get(0)?, r.get(1)?)))
            .expect("message rows")
            .collect::<rusqlite::Result<_>>()
            .expect("message rows");
        let unsubscribe = messages.into_iter().find_map(|(entry, conversation)| {
            let u = st.unsubscribe(a, &entry).expect("unsubscribe")?;
            u.done_ms.is_none().then_some((entry, conversation, u))
        });
        let name = if author.trim().is_empty() { sender } else { author.trim() };
        let listish = unsubscribe.is_some() || sig.list || sig.unsubscribe || sig.bulk || sig.campaign;
        Some((name.to_owned(), bundle_to_split(&bundle).to_owned(), listish, unsubscribe))
    }

    /// The suggestions as they were made before: mail first, one sender at a time.
    fn recommendations_before(st: &Store, account: Option<&str>, limit: usize, now: i64) -> Vec<Recommendation> {
        let rows = st.load_signal_rows(account).expect("rows");
        let agg = Store::domain_aggregates(&rows, now);
        let mut scored: Vec<(f64, Recommendation)> = vec![];
        for r in &rows {
            let blocked: bool = st
                .db
                .query_row("SELECT EXISTS(SELECT 1 FROM blocked_sender WHERE address=?1)", [&r.sender], |x| x.get(0))
                .expect("blocked");
            let choice = st.sender_choice(&r.account, &r.sender).expect("choice");
            if blocked || !matches!(choice, None | Some(SenderChoiceKind::Keep | SenderChoiceKind::Yes)) {
                continue;
            }
            let Some((name, current_split, listish, unsubscribe)) = context_before(st, &r.account, &r.sender) else {
                continue;
            };
            let prior = Store::domain_prior_for(&agg, r, now);
            let (p_engage, _, confidence, _) = score_sender(r.pos_weight, r.neg_weight, r.last_event_ms, now, prior);
            let unopened = r.archived_unopened.saturating_add(r.deleted_unopened);
            let (kind, suggested_split, actions, reason) = if current_split == "important" {
                let denom = r.opened.saturating_add(unopened);
                let open_rate = if denom > 0 { f64::from(r.opened) / f64::from(denom) } else { 0.0 };
                if unopened < DEMOTE_MIN_UNOPENED
                    || p_engage > DEMOTE_MAX_P_ENGAGE
                    || r.replied > 0
                    || r.starred_or_pinned > 0
                    || open_rate > DEMOTE_MAX_OPEN_RATE
                {
                    continue;
                }
                use RecommendationAction::{Keep, MoveToFeed, MoveToOther, Unsubscribe as Leave};
                let (kind, split, mut actions) =
                    if r.deleted_unopened >= UNSUB_MIN_DELETED_UNOPENED && unsubscribe.is_some() {
                        (RecommendationKind::UnsubscribeCandidate, "other", vec![Leave, MoveToOther, MoveToFeed])
                    } else if listish {
                        (RecommendationKind::DemoteToFeed, "feed", vec![MoveToFeed, MoveToOther])
                    } else {
                        (RecommendationKind::DemoteToOther, "other", vec![MoveToOther, MoveToFeed])
                    };
                if unsubscribe.is_some() && !actions.contains(&Leave) {
                    actions.push(Leave);
                }
                actions.push(Keep);
                (kind, split, actions, demote_reason(&name, r, kind))
            } else {
                let positive = r.opened.saturating_add(r.starred_or_pinned);
                let mostly = unopened == 0 || r.opened.saturating_add(r.replied) >= unopened.saturating_mul(3);
                if p_engage < PROMOTE_MIN_P_ENGAGE || (r.replied < 1 && positive < PROMOTE_MIN_OPENS) || !mostly {
                    continue;
                }
                (
                    RecommendationKind::PromoteToImportant,
                    "important",
                    vec![RecommendationAction::MoveToImportant],
                    promote_reason(&name, &current_split, r),
                )
            };
            if st.is_dismissed(&r.account, &r.sender, kind, r.total_events(), now).expect("dismissed") {
                continue;
            }
            scored.push((
                confidence * (p_engage - 0.5).abs(),
                Recommendation {
                    id: recommendation_id(kind, &r.account, &r.sender),
                    account: r.account.clone(),
                    sender: r.sender.clone(),
                    name,
                    kind,
                    current_split,
                    suggested_split: suggested_split.to_owned(),
                    reason,
                    actions,
                    p_engage,
                    confidence,
                    opened: r.opened,
                    replied: r.replied,
                    archived_unopened: r.archived_unopened,
                    deleted_unopened: r.deleted_unopened,
                    starred_or_pinned: r.starred_or_pinned,
                    last_event_ms: r.last_event_ms,
                    unsubscribe,
                },
            ));
        }
        scored.sort_by(|(sx, x), (sy, y)| {
            sy.total_cmp(sx)
                .then(y.last_event_ms.cmp(&x.last_event_ms))
                .then_with(|| x.sender.cmp(&y.sender))
        });
        scored.into_iter().take(limit.clamp(1, 100)).map(|(_, rec)| rec).collect()
    }

    /// Another account beside `test_store`'s.
    fn add_account(st: &mut Store, id: &str) {
        st.register(&s::Discovery {
            account: id.into(),
            name: id.into(),
            source_kind: "google".into(),
            identity: s::Actor { name: "Test Owner".into(), endpoint: Some(format!("owner@{id}.test")) },
            mark_hue: 0.5,
            filing: s::Filing::Labels,
            capabilities: vec![(s::Feature::Archive, s::Support::Native)],
            stream: "main".into(),
            collections: vec![s::Collection { key: format!("{id}:inbox"), name: "Inbox".into(), role: s::Role::Inbox }],
            label_colors: vec![],
        })
        .expect("register");
    }

    /// One message in its own conversation, written straight to the tables.
    fn put_message(st: &Store, a: &str, id: &str, author: &str, endpoint: Option<&str>, date_ms: i64, category: &str) {
        st.db
            .prepare_cached("INSERT INTO conversations(a,id,title,last_ms,category,team) VALUES(?1,?2,'',?3,?4,0)")
            .expect("conversation")
            .execute(params![a, id, date_ms, category])
            .expect("conversation row");
        st.db
            .prepare_cached("INSERT INTO entries(a,id,conversation,author,endpoint,date_ms,preview,unread,starred) VALUES(?1,?2,?2,?3,?4,?5,'',0,0)")
            .expect("message")
            .execute(params![a, id, author, endpoint, date_ms])
            .expect("message row");
    }

    /// `n` = opened, replied, archived unopened, deleted unopened, starred.
    fn put_signal(st: &Store, a: &str, sender: &str, n: [u32; 5], last_ms: i64) {
        let [opened, replied, archived, deleted, starred] = n;
        let pos = f64::from(opened) * W_OPENED + f64::from(replied) * W_REPLIED + f64::from(starred) * W_STARRED;
        let neg = f64::from(archived) * W_ARCHIVED_UNOPENED + f64::from(deleted) * W_DELETED_UNOPENED;
        let domain = sender.rsplit_once('@').map_or("", |(_, d)| d);
        st.db
            .prepare_cached(
                "INSERT INTO sender_signal(a,sender,domain,opened,replied,archived_unopened,deleted_unopened,starred_or_pinned,pos_weight,neg_weight,last_event_ms) \
                 VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)",
            )
            .expect("signal")
            .execute(params![a, sender, domain, opened, replied, archived, deleted, starred, pos, neg, last_ms])
            .expect("signal row");
    }

    /// Times run, and SQLite's steps in all, of a statement kept on this connection.
    fn work(st: &Store, sql: &str) -> (i32, i32) {
        let q = st.db.prepare_cached(sql).expect("statement");
        (q.get_status(rusqlite::StatementStatus::Run), q.get_status(rusqlite::StatementStatus::VmStep))
    }

    #[test]
    fn suggestions_are_the_same_as_one_sender_at_a_time() {
        const DAY: i64 = 86_400_000;
        let now = 1_780_000_000_000_i64;
        let (_dir, mut st) = test_store("same");
        add_account(&mut st, "acct2");
        add_account(&mut st, "acct3");
        st.init_quiet().expect("quiet");
        // The same numbers on every run (a linear congruential generator).
        let mut seed = 7_u64;
        let mut pick = |n: u64| {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            (seed >> 33) % n
        };
        for a in ["acct1", "acct2", "acct3"] {
            // Ids are the same in every account, and dates tie often.
            for m in 0..700 {
                let who = pick(64);
                let endpoint = match pick(8) {
                    0 => format!("  S{who}@List{}.Test ", who % 7),
                    1 => format!("s{who}@LIST{}.test", who % 7),
                    // Only spaces and ASCII letters are folded, so these are other senders.
                    2 => format!("\ts{who}@list{}.test", who % 7),
                    3 => format!("É{who}@list{}.test", who % 7),
                    _ => format!("s{who}@list{}.test", who % 7),
                };
                let author = ["", "  ", " Ann Lee ", "Zoë \"Z\" O'Neil"][pick(4) as usize];
                let category = ["People", "People", "Newsletters", "Updates"][pick(4) as usize];
                let id = format!("m{m}");
                let endpoint = (pick(40) > 0).then_some(endpoint);
                put_message(&st, a, &id, author, endpoint.as_deref(), now - pick(12) as i64 * DAY, category);
                if pick(3) == 0 {
                    let bundle = ["People", "Newsletters", "Notifications"][pick(3) as usize];
                    st.db.execute("INSERT INTO filing(a,id,bundle,basis) VALUES(?1,?2,?3,'')", params![a, id, bundle]).expect("filing");
                }
                if pick(6) == 0 {
                    let header = ["<https://list.test/leave>", "<mailto:leave@list.test>", "nothing to follow"][pick(3) as usize];
                    st.db
                        .execute("INSERT INTO compose_headers(a,entry,mid,refs,reply_to,subject,unsub,unsub_post) VALUES(?1,?2,'','','','',?3,1)", params![a, id, header])
                        .expect("header");
                    if pick(3) == 0 {
                        st.unsubscribed(a, &id, "link", now).expect("unsubscribed");
                    }
                }
                if pick(5) == 0 {
                    st.db.execute("INSERT INTO mail_signals(a,entry,bits) VALUES(?1,?2,?3)", params![a, id, pick(256) as i64]).expect("signals");
                }
            }
            // 64 to 69 have no mail at all.
            for who in 0..70 {
                let sender = format!("{}{who}@list{}.test", if who % 9 == 0 { "É" } else { "s" }, who % 7);
                let few = |v: u64| u32::try_from(v).expect("small");
                let n = match pick(5) {
                    0 | 1 => [0, 0, few(pick(6)), few(pick(6)), 0],
                    2 | 3 => [few(pick(6)), few(pick(3)), 0, 0, few(pick(3))],
                    _ => [few(pick(9)), few(pick(2)), few(pick(4)), few(pick(3)), few(pick(2))],
                };
                put_signal(&st, a, &sender, n, now - pick(3) as i64 * 20 * DAY);
                match pick(16) {
                    0 => st.set_sender_choice(a, &sender, Some(SenderChoiceKind::Keep), now).expect("keep"),
                    1 => st.set_sender_choice(a, &sender, Some(SenderChoiceKind::Feed), now).expect("feed"),
                    2 => {
                        st.db.execute("INSERT OR IGNORE INTO blocked_sender(address,name,at_ms) VALUES(?1,'',0)", [&sender]).expect("block");
                    }
                    3 | 4 => {
                        let kind = [RecommendationKind::DemoteToFeed, RecommendationKind::DemoteToOther, RecommendationKind::UnsubscribeCandidate, RecommendationKind::PromoteToImportant][pick(4) as usize];
                        st.dismiss_recommendation(&recommendation_id(kind, a, &sender), now).expect("dismiss");
                    }
                    _ => {}
                }
            }
        }
        let mut kinds = BTreeSet::new();
        for at in [now, now + 30 * DAY, now + 100 * DAY] {
            for account in [None, Some("acct1"), Some("acct2"), Some("acct3"), Some("nobody")] {
                for limit in [1, 3, 20, 100] {
                    let new = st.recommendations(account, limit, at).expect("suggestions");
                    assert_eq!(new, recommendations_before(&st, account, limit, at), "{account:?}, {limit}, {at}");
                    kinds.extend(new.iter().map(|r| r.kind.as_str()));
                }
                // The names and splits of `sender_insights` come from the same place.
                for seen in st.sender_insights(account, None, 200, at).expect("insights") {
                    let (name, split) = match context_before(&st, &seen.account, &seen.sender) {
                        Some((name, split, ..)) => (name, Some(split)),
                        None => (seen.sender.clone(), None),
                    };
                    assert_eq!((seen.name, seen.current_split), (name, split), "{}", seen.sender);
                }
            }
        }
        assert_eq!(kinds.len(), 4, "every kind of suggestion came up: {kinds:?}");
        // Leaving a list by hand still looks up its one sender the same way.
        for who in 0..70 {
            let sender = format!("s{who}@list{}.test", who % 7);
            let before = context_before(&st, "acct2", &sender).and_then(|c| c.3);
            assert_eq!(st.sender_unsubscribe("acct2", &sender).expect("unsubscribe"), before);
        }
    }

    #[test]
    fn suggestions_read_the_mail_once_however_many_senders() {
        const SENDERS: i32 = 60;
        const EACH: i32 = 20;
        let now = 1_780_000_000_000_i64;
        let (_dir, mut st) = test_store("once");
        // As the app's reading connection has it, so that no statement's counts are dropped.
        st.db.set_prepared_statement_cache_capacity(96);
        for m in 0..SENDERS * EACH {
            let sender = format!("s{}@list{0}.test", m % SENDERS);
            put_message(&st, "acct1", &format!("m{m}"), "", Some(&sender), now - i64::from(m), "People");
        }
        // Dealt with, but nothing to suggest: no mail is read at all.
        for who in 0..SENDERS {
            put_signal(&st, "acct1", &format!("s{who}@list{who}.test"), [2, 0, 1, 1, 0], now);
        }
        assert!(st.recommendations(None, 100, now).expect("none").is_empty());
        assert_eq!(work(&st, MESSAGES_FROM).0 + work(&st, MESSAGES_FROM_IN).0, 0);

        // Every one of them could be suggested: one read of the mail for them all.
        st.db.execute("DELETE FROM sender_signal", []).expect("clear");
        for who in 0..SENDERS {
            put_signal(&st, "acct1", &format!("s{who}@list{who}.test"), [0, 0, 4, 0, 0], now);
        }
        let new = st.recommendations(None, 100, now).expect("all");
        assert_eq!(new.len(), 60);
        let (runs, steps) = work(&st, MESSAGES_FROM);
        assert_eq!((runs, work(&st, MESSAGES_FROM_IN).0), (1, 0));
        // The way it was: two reads of the mail for each sender.
        assert_eq!(new, recommendations_before(&st, None, 100, now));
        let (one, two) = (work(&st, ONE_SENDER), work(&st, ONE_SENDER_UNSUBSCRIBE));
        assert_eq!((one.0, two.0), (SENDERS, SENDERS));
        assert!(steps * 20 < one.1 + two.1, "{steps} steps now, {} before", one.1 + two.1);

        // The names and splits of the person's senders: one read as well.
        assert_eq!(st.sender_insights(None, None, 200, now).expect("insights").len(), 60);
        assert_eq!(work(&st, MESSAGES_FROM).0, 2);

        // With a second account nobody asks about, only the first one's mail is read.
        add_account(&mut st, "acct2");
        for m in 0..SENDERS * EACH {
            put_message(&st, "acct2", &format!("m{m}"), "", Some("s1@list1.test"), now, "People");
        }
        assert_eq!(st.recommendations(None, 100, now).expect("two accounts"), new);
        assert_eq!((work(&st, MESSAGES_FROM).0, work(&st, MESSAGES_FROM_IN).0), (2, 1));
    }
}
