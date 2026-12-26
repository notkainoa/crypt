//! Aplos: AI triage's persistence (schema 28). Machine decisions (`thread_triage`) and the
//! person's own word (`triage_overrides`, `triage_sender_rules`) live in separate tables and are
//! resolved only when projecting, so a late model answer can never undo a move the person made.
//!
//! Rules this module keeps (the Wave 4A locks):
//! - No foreign key to `conversations`: a thread merge, a UIDVALIDITY re-key or a mesh apply
//!   deletes conversation rows, and paid output and overrides must survive that. Every table
//!   references `accounts(id)` only (as `pinned_conversation` and `filing_override` do).
//! - No generated columns (salvage copies with `SELECT *`), no enum CHECKs on precious tables
//!   (validated in Rust; unknown slugs read as absent and are never rewritten).
//! - `mail_fts` is untouched: the summaries' own index is `triage_fts`.
//! - A decision commits only over the input it was made from (`decided_from_entry`) and the
//!   revision it read (`expect_rev`); reading mail (`seen_upto`) never changes its content hash.
//!
//! Projection (`publish_aplos`, inside `Store::publish`): every inbox conversation gets one more
//! row, in `@home` (kind: its Home section) or in a bucket scope (kind: its filing bundle), and
//! Receipts & Records gathers from `@live`. Precedence: `triage_overrides` > `filing_override` and
//! the sender choices (the person's older moves) > `ai_thread_held` > `thread_triage` (placing
//! states only, never when prompt injection was suspected) > the deterministic filing fallback.
use crate::{Error, Result, Store};
use inbox_api::triage::*;
use rusqlite::{OptionalExtension, Transaction, params};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap};

/// History rows kept per conversation (undo, evals).
const HISTORY_KEEP: i64 = 5;
/// A learning signal repeated this many times for one sender offers a permanent rule.
pub const LEARNING_OFFER_AT: u32 = 3;
/// Maximum characters persisted for `StoredAiConfig.personal_context`.
pub const PERSONAL_CONTEXT_MAX_CHARS: usize = 4_000;
/// Maximum characters for a single-line chat session preview.
const CHAT_PREVIEW_MAX_CHARS: usize = 140;
/// Maximum entries kept in persisted `Last searched` history.
const RECENT_SEARCHES_LIMIT: usize = 12;
const AI_CONFIG_ROW_ID: i64 = 1;
const RECENT_SEARCHES_ROW_ID: i64 = 2;
const DAY_MS: i64 = 86_400_000;
const ACTIVE_INBOX_DAYS: i64 = 30;

/// What a triage writer commits for one conversation (the engine's triage pipeline, or the
/// demo seed). Lists longer than their limits are cut when written.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TriageRecord {
    pub account: String,
    pub conversation: String,
    pub job: AplosJob,
    pub bucket: SidebarBucket,
    pub section: Option<HomeSection>,
    pub treatment: Treatment,
    pub state: TriageState,
    pub decided_by: DecidedBy,
    pub confidence: f32,
    pub sure: bool,
    pub short_summary: Option<String>,
    pub due_date_ms: Option<i64>,
    pub due_date_only: bool,
    pub awaiting_reply: bool,
    pub waiting_overdue: bool,
    pub why: Option<String>,
    /// The sentence that asks, as the sender wrote it (`ThreadTriageRow::quote`).
    pub quote: Option<String>,
    pub prompt_injection_suspected: bool,
    pub model: Option<String>,
    pub prompt_version: u32,
    pub row_actions: Vec<SuggestedAction>,
    pub summary: Option<ThreadSummary>,
    pub reader_actions: Vec<SuggestedAction>,
    pub quick_replies: Vec<SuggestedAction>,
    /// The newest message the decision read (an entry id). When given, the commit is refused
    /// (`TriageCommit::Stale`) if the conversation's newest message is another one by then.
    pub decided_from_entry: Option<String>,
    /// How far the person has read; kept, never part of the content hash.
    pub seen_upto: Option<String>,
    /// Its words may tell of a draft: a build that read drafts as mail wrote them. They stay on this
    /// device until the conversation is sorted again (`Store::thread_triage_to_send`).
    pub old_words: bool,
}

/// How a `put_thread_triage` went.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TriageCommit {
    /// Kept, at this (global, monotonic) triage revision.
    Written { rev: u64 },
    /// Same content as kept: nothing changed but the input fence and `seen_upto`.
    Unchanged { rev: u64 },
    /// Refused: newer mail came, or the row moved on since `expect_rev`. Re-enqueue.
    Stale,
}

/// The person's move of one conversation (`triage_overrides`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TriageOverride {
    pub bucket: Option<SidebarBucket>,
    pub section: Option<HomeSection>,
    pub treatment: Option<Treatment>,
    pub revision: i64,
    pub at_ms: i64,
}

/// A rule about one sender's mail (`triage_sender_rules`: kind memory and \"always\" choices).
/// `shape` narrows it to one kind of their mail (a normalized subject shape); \"\" is all of it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SenderRule {
    pub account: String,
    pub sender: String,
    pub shape: String,
    pub job: Option<AplosJob>,
    pub bucket: Option<SidebarBucket>,
    pub section: Option<HomeSection>,
    pub treatment: Option<Treatment>,
    /// \"user\", \"accepted_offer\", \"kind_memory\".
    pub source: String,
    pub hits: u64,
    pub at_ms: i64,
}

/// Remembered per-provider model choices (`StoredAiConfig.provider_models`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredProviderModels {
    pub triage_model: String,
    pub chat_model: String,
    /// Last used on a server of the person's own, which may have models the provider doesn't.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub own_server: bool,
}

/// The AI settings as kept (`ai_provider_config`): never a key, only each provider's keychain
/// handle and where its key comes from.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredAiConfig {
    pub provider: AiProviderId,
    pub triage_model: String,
    pub chat_model: String,
    /// Configured reasoning / thinking level for fast triage (`#[serde(default)]` = `Auto`).
    #[serde(default)]
    pub triage_reasoning: ReasoningLevel,
    /// Configured reasoning / thinking level for chat & drafts (`#[serde(default)]` = `Auto`).
    #[serde(default)]
    pub chat_reasoning: ReasoningLevel,
    pub custom_base_url: Option<String>,
    pub auto_triage: bool,
    pub daily_token_cap: u64,
    /// Per provider slug: the keychain item's handle (a UUID) and the key's source.
    pub keys: std::collections::BTreeMap<String, StoredKey>,
    /// Per provider slug: last chosen triage and chat models, preserved across provider switches.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub provider_models: std::collections::BTreeMap<String, StoredProviderModels>,
    /// User-authored personal context injected into prompts (trimmed, capped at 4,000 chars).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub personal_context: String,
    /// Saved default catch-up scope for inbox triage runs.
    #[serde(default)]
    pub catchup_scope: TriageCatchupScope,
    /// Account ids with AI triage disabled.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub disabled_accounts: BTreeSet<String>,
    /// The person chose no AI (`AiConfigView::off`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub off: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredKey {
    pub handle: Option<String>,
    pub source: KeySource,
}

impl Default for StoredAiConfig {
    fn default() -> Self {
        let v = AiConfigView::default();
        Self {
            provider: v.provider,
            triage_model: v.triage_model,
            chat_model: v.chat_model,
            triage_reasoning: v.triage_reasoning,
            chat_reasoning: v.chat_reasoning,
            custom_base_url: None,
            auto_triage: v.auto_triage,
            daily_token_cap: v.daily_token_cap,
            keys: Default::default(),
            provider_models: Default::default(),
            personal_context: v.personal_context,
            catchup_scope: v.catchup_scope,
            disabled_accounts: v.disabled_accounts,
            off: v.off,
        }
    }
}

/// Where the models chosen for Ollama are kept while Apple Intelligence is written down under its name.
const OLLAMA_BEFORE: &str = "ollama_before_apple";

impl StoredAiConfig {
    /// These settings as they are written down. A build from before Apple Intelligence can't read its
    /// name, and would take the defaults for all of them: Gemini, and no account with AI off. So it is
    /// written as Ollama on this Mac with a model only Aplos knows (`APPLE_MODEL`): that build keeps
    /// the rest, and asks nobody but this Mac.
    fn as_kept(&self) -> Self {
        let mut kept = self.clone();
        if kept.provider == AiProviderId::AppleIntelligence {
            kept.provider = AiProviderId::Ollama;
            (kept.triage_model, kept.chat_model) = (APPLE_MODEL.to_owned(), APPLE_MODEL.to_owned());
            kept.custom_base_url = None;
            // That build takes the name for Ollama's own model, and forgets the one chosen for it.
            if let Some(own) = kept.provider_models.get(AiProviderId::Ollama.slug()).cloned() {
                kept.provider_models.insert(OLLAMA_BEFORE.to_owned(), own);
            }
        }
        kept
    }

    /// Back from `as_kept`, also once such a build has written them again.
    fn from_kept(mut self) -> Self {
        if self.provider == AiProviderId::Ollama && self.triage_model == APPLE_MODEL && self.chat_model == APPLE_MODEL {
            self.provider = AiProviderId::AppleIntelligence;
            self.custom_base_url = None;
        }
        let before = self.provider_models.remove(OLLAMA_BEFORE);
        let ollama = AiProviderId::Ollama.slug();
        if self.provider_models.get(ollama).is_some_and(|m| m.triage_model == APPLE_MODEL || m.chat_model == APPLE_MODEL) {
            self.provider_models.remove(ollama);
            self.provider_models.extend(before.map(|own| (ollama.to_owned(), own)));
        }
        self
    }

    /// How many tokens a day the provider in use may take: Apple Intelligence is free, so any number.
    pub fn cap_today(&self) -> u64 {
        if self.provider == AiProviderId::AppleIntelligence { u64::MAX } else { self.daily_token_cap }
    }

    /// What to set aside of the day's tokens for a request of about `estimate`: nothing for Apple
    /// Intelligence, whose requests must not stand in the way of a paid provider's.
    pub fn to_reserve(&self, estimate: u64) -> u64 {
        if self.provider == AiProviderId::AppleIntelligence { 0 } else { estimate }
    }

    /// The view any client may read, with today's spend.
    pub fn view(&self, daily_tokens_used: u64) -> AiConfigView {
        AiConfigView {
            provider: self.provider,
            triage_model: self.triage_model.clone(),
            chat_model: self.chat_model.clone(),
            triage_reasoning: self.triage_reasoning,
            chat_reasoning: self.chat_reasoning,
            custom_base_url: self.custom_base_url.clone(),
            auto_triage: self.auto_triage,
            daily_token_cap: self.daily_token_cap,
            daily_tokens_used,
            key_source: self.keys.get(self.provider.slug()).map_or(KeySource::None, |k| k.source),
            personal_context: self.personal_context.clone(),
            catchup_scope: self.catchup_scope,
            disabled_accounts: self.disabled_accounts.clone(),
            off: self.off,
            // (The engine's to say.)
            ready: None,
            writes: None,
            answers: None,
            phone_may_change: false,
            reader: None,
            what_is_sent: None,
        }
    }

    /// Puts current models in place of old starting ones that are gone (`retired_default_replacement`),
    /// for the provider in use and the remembered ones. Not where the person's own server answers in
    /// the provider's place: it may still have them.
    fn replace_retired_defaults(&mut self) {
        let renew = |provider: AiProviderId, triage: &mut String, chat: &mut String| {
            for (model, for_chat) in [(triage, false), (chat, true)] {
                if let Some(new) = provider.retired_default_replacement(model, for_chat) {
                    *model = new.to_owned();
                }
            }
        };
        let in_use = self.provider;
        let own_server = self.names_are_of_own_server();
        if !own_server {
            renew(in_use, &mut self.triage_model, &mut self.chat_model);
        }
        for (slug, models) in &mut self.provider_models {
            if let Some(provider) = AiProviderId::from_slug(slug)
                && !models.own_server
                && !(own_server && provider == in_use)
            {
                renew(provider, &mut models.triage_model, &mut models.chat_model);
            }
        }
    }

    /// Whether the models in use were chosen on a server of the person's own. They stay so while its
    /// address is gone (another provider was tried in between), until a model is picked.
    fn names_are_of_own_server(&self) -> bool {
        self.custom_base_url.is_some() || self.provider_models.get(self.provider.slug()).is_some_and(|m| m.own_server)
    }

    /// The patch applied. Remembers models per provider, clears custom base URL on provider
    /// switch unless explicitly provided, and normalizes model ids against the active provider.
    pub fn apply(&mut self, p: &AiConfigPatch) {
        let prev = self.provider;
        if let Some(next) = p.provider
            && next != prev
        {
            self.provider_models.insert(
                prev.slug().to_owned(),
                StoredProviderModels {
                    triage_model: prev.normalize_model(&self.triage_model, false),
                    chat_model: prev.normalize_model(&self.chat_model, true),
                    own_server: self.names_are_of_own_server(),
                },
            );
            self.provider = next;
            let remembered = self.provider_models.get(next.slug()).cloned();
            if p.triage_model.is_none() {
                self.triage_model = remembered
                    .as_ref()
                    .map(|m| m.triage_model.trim())
                    .filter(|m| next.model_matches(m))
                    .map(str::to_owned)
                    .unwrap_or_else(|| next.default_triage_model().to_owned());
            }
            if p.chat_model.is_none() {
                self.chat_model = remembered
                    .as_ref()
                    .map(|m| m.chat_model.trim())
                    .filter(|m| next.model_matches(m))
                    .map(str::to_owned)
                    .unwrap_or_else(|| next.default_chat_model().to_owned());
            }
            if p.custom_base_url.is_none() {
                self.custom_base_url = None;
            }
        }
        if let Some(m) = &p.triage_model {
            self.triage_model = self.provider.normalize_model(m, false);
        }
        if let Some(m) = &p.chat_model {
            self.chat_model = self.provider.normalize_model(m, true);
        }
        if let Some(r) = p.triage_reasoning {
            self.triage_reasoning = r;
        }
        if let Some(r) = p.chat_reasoning {
            self.chat_reasoning = r;
        }
        if p.clear_custom_base_url {
            self.custom_base_url = None;
        } else if let Some(u) = &p.custom_base_url {
            let cleaned = u.trim().trim_end_matches('/').to_owned();
            self.custom_base_url = if cleaned.is_empty() { None } else { Some(cleaned) };
        }
        let changed = p.triage_model.is_some() || p.chat_model.is_some() || p.clear_custom_base_url;
        let own_server = if changed { self.custom_base_url.is_some() } else { self.names_are_of_own_server() };
        self.provider_models.insert(
            self.provider.slug().to_owned(),
            StoredProviderModels {
                triage_model: self.triage_model.clone(),
                chat_model: self.chat_model.clone(),
                own_server,
            },
        );
        if let Some(on) = p.auto_triage {
            self.auto_triage = on;
        }
        match p.off {
            Some(true) => (self.off, self.auto_triage) = (true, false),
            Some(false) => self.off = false,
            None if p.provider.is_some() || p.auto_triage == Some(true) => self.off = false,
            None => {}
        }
        if let Some(cap) = p.daily_token_cap {
            self.daily_token_cap = cap;
        }
        if let Some(ctx) = &p.personal_context {
            self.personal_context = ctx.trim().chars().take(PERSONAL_CONTEXT_MAX_CHARS).collect();
        }
        if let Some(scope) = p.catchup_scope {
            self.catchup_scope = scope;
        }
        if let Some((acct, enabled)) = &p.set_account_enabled {
            let acct = acct.trim();
            if !acct.is_empty() {
                if *enabled {
                    self.disabled_accounts.remove(acct);
                } else {
                    self.disabled_accounts.insert(acct.to_owned());
                }
            }
        }
    }
}

/// Coverage of AI triage across visible inbox conversations.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TriageCoverage {
    /// Total visible inbox conversations.
    pub total: u64,
    /// Inbox conversations with a fresh decision (`ready` or `seeded`).
    pub triaged: u64,
    /// Inbox conversations needing triage (no row, `pending`, `stale`, or `failed`).
    pub untriaged: u64,
    /// Inbox conversations in `failed` / `error` state.
    pub failed: u64,
    /// Conversations currently queued in `triage_queue`.
    pub pending: u64,
}

const INBOX_CONVS_SLOT_CTE: &str = "WITH inbox_convs(a, id, sort_ms) AS (
    SELECT s.a, s.id, s.date
    FROM scope_slot s
    WHERE s.scope = '@inboxes'
      AND s.a IN (SELECT id FROM accounts WHERE kind!='synthetic' OR NOT EXISTS(SELECT 1 FROM accounts WHERE kind!='synthetic'))
)";

const INBOX_CONVS_FALLBACK_CTE: &str = "WITH inbox_convs(a, id, sort_ms) AS (
    SELECT c.a, c.id, c.last_ms
    FROM conversations c
    WHERE c.a IN (SELECT id FROM accounts WHERE kind!='synthetic' OR NOT EXISTS(SELECT 1 FROM accounts WHERE kind!='synthetic'))
      AND EXISTS(
          SELECT 1 FROM entries e
          JOIN memberships m ON (m.a, m.entry) = (e.a, e.id)
          JOIN collections b ON (b.a, b.id) = (m.a, m.box)
          WHERE e.a = c.a AND e.conversation = c.id AND b.role = 'inbox'
            AND NOT EXISTS(
                SELECT 1 FROM memberships m2
                JOIN collections b2 ON (b2.a, b2.id) = (m2.a, m2.box)
                WHERE (m2.a, m2.entry) = (e.a, e.id) AND b2.role IN ('junk', 'trash')
            )
      )
)";

const LIVE_CONVS_SLOT_CTE: &str = "WITH live_convs(a, id, sort_ms, in_inbox) AS (
    SELECT s.a, s.id, s.date,
           EXISTS(SELECT 1 FROM scope_slot i WHERE i.scope = '@inboxes' AND i.a = s.a AND i.id = s.id)
    FROM scope_slot s
    WHERE s.scope = '@live'
      AND s.a IN (SELECT id FROM accounts WHERE kind!='synthetic' OR NOT EXISTS(SELECT 1 FROM accounts WHERE kind!='synthetic'))
      AND s.a NOT IN (SELECT value FROM json_each(?1))
)";

/// `LIVE_CONVS_SLOT_CTE` from the older of the two cutoffs (`?2`, `?3`) on, so `slot_date` skips the
/// mail before both. Only for questions that take nothing older than either: `triage_scope_counts`
/// also counts 90 days and everything.
const LIVE_CONVS_SINCE_SLOT_CTE: &str = "WITH live_convs(a, id, sort_ms, in_inbox) AS (
    SELECT s.a, s.id, s.date,
           EXISTS(SELECT 1 FROM scope_slot i WHERE i.scope = '@inboxes' AND i.a = s.a AND i.id = s.id)
    FROM scope_slot s
    WHERE s.scope = '@live'
      AND s.date >= min(?2,?3)
      AND s.a IN (SELECT id FROM accounts WHERE kind!='synthetic' OR NOT EXISTS(SELECT 1 FROM accounts WHERE kind!='synthetic'))
      AND s.a NOT IN (SELECT value FROM json_each(?1))
)";

const LIVE_CONVS_FALLBACK_CTE: &str = "WITH live_convs(a, id, sort_ms, in_inbox) AS (
    SELECT c.a, c.id, c.last_ms,
           EXISTS(
               SELECT 1 FROM entries e
               JOIN memberships m ON (m.a, m.entry) = (e.a, e.id)
               JOIN collections b ON (b.a, b.id) = (m.a, m.box)
               WHERE e.a = c.a AND e.conversation = c.id AND b.role = 'inbox'
                 AND NOT EXISTS(
                     SELECT 1 FROM memberships m2
                     JOIN collections b2 ON (b2.a, b2.id) = (m2.a, m2.box)
                     WHERE (m2.a, m2.entry) = (e.a, e.id) AND b2.role IN ('junk', 'trash')
                 )
           )
    FROM conversations c
    WHERE c.a IN (SELECT id FROM accounts WHERE kind!='synthetic' OR NOT EXISTS(SELECT 1 FROM accounts WHERE kind!='synthetic'))
      AND c.a NOT IN (SELECT value FROM json_each(?1))
      AND EXISTS(
          SELECT 1 FROM entries e
          WHERE e.a = c.a AND e.conversation = c.id
            AND NOT EXISTS(
                SELECT 1 FROM memberships m2
                JOIN collections b2 ON (b2.a, b2.id) = (m2.a, m2.box)
                WHERE (m2.a, m2.entry) = (e.a, e.id) AND b2.role IN ('junk', 'trash', 'drafts')
            )
      )
)";

/// A queued conversation (`triage_queue`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QueuedTriage {
    pub account: String,
    pub conversation: String,
    /// 0 first: 0 visible, 1 new arrivals, 2 recent backfill, 3 the rest.
    pub priority: i64,
    pub reason: String,
    pub attempts: i64,
    pub enqueued_ms: i64,
}

/// The day a spend counts in (UTC days since the epoch).
pub fn usage_day(now_ms: i64) -> i64 {
    now_ms.div_euclid(86_400_000)
}

/// The SQL for a bucket slug's projection scope (NULL for Home and unknown slugs).
fn bucket_scope_sql(col: &str) -> String {
    format!("CASE {col} WHEN 'receipts_records' THEN '{BUCKET_RECORDS}' WHEN 'newsletters' THEN '{BUCKET_NEWSLETTERS}' WHEN 'everything_else' THEN '{BUCKET_EVERYTHING_ELSE}' END")
}
/// The SQL for a Home section slug kept as it is (NULL for anything else).
fn section_sql(col: &str) -> String {
    format!("CASE WHEN {col} IN ('needs_you','updates','new_people','waiting_on') THEN {col} END")
}
/// The deterministic fallback: a filing bundle's destination.
fn fallback_sql(kind: &str) -> String {
    format!(
        "CASE {kind} WHEN 'People' THEN 'needs_you' WHEN 'Deliveries' THEN 'updates' WHEN 'Notifications' THEN 'updates' WHEN 'Newsletters' THEN '{BUCKET_NEWSLETTERS}' WHEN 'Receipts' THEN '{BUCKET_RECORDS}' WHEN 'Promotions' THEN '{BUCKET_EVERYTHING_ELSE}' WHEN 'Social' THEN '{BUCKET_EVERYTHING_ELSE}' ELSE 'needs_you' END"
    )
}

fn fnv(bytes: impl IntoIterator<Item = u8>) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{h:016x}")
}

/// The name in draft_migration that says until when answers were written that may quote a draft: when the
/// last one there was made. (Not its row: SQLite gives the numbers of deleted rows out again.)
pub(crate) const OLD_ANSWERS: &str = "answers-from-drafts-until:";

/// The kept JSON of a reader's detail (`thread_triage.detail_json`), versioned: a blob that
/// doesn't parse reads as absent.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Detail {
    v: u32,
    #[serde(default)]
    summary: Option<ThreadSummary>,
    #[serde(default)]
    reader_actions: Vec<SuggestedAction>,
    #[serde(default)]
    quick_replies: Vec<SuggestedAction>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    waiting_overdue: bool,
    /// Absent in what an earlier build kept, which an earlier build in turn leaves out unread.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    quote: Option<String>,
    /// Written from mail alone, without drafts (`TriageRecord::old_words` where it's absent).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    mail_only: bool,
}

impl TriageRecord {
    /// The content hash: every field that is the decision, never `seen_upto` or the input fence.
    pub fn content_hash(&self) -> String {
        let row = serde_json::to_string(&self.row_actions).unwrap_or_default();
        let detail = self.detail_json();
        let parts = [
            self.job.slug().to_owned(),
            self.bucket.slug().to_owned(),
            self.section.map(HomeSection::slug).unwrap_or_default().to_owned(),
            self.treatment.slug().to_owned(),
            self.state.slug().to_owned(),
            self.decided_by.slug().to_owned(),
            format!("{:.3}", self.confidence),
            u8::from(self.sure).to_string(),
            self.short_summary.clone().unwrap_or_default(),
            self.due_date_ms.map(|d| d.to_string()).unwrap_or_default(),
            u8::from(self.due_date_only).to_string(),
            u8::from(self.awaiting_reply).to_string(),
            self.why.clone().unwrap_or_default(),
            u8::from(self.prompt_injection_suspected).to_string(),
            self.model.clone().unwrap_or_default(),
            self.prompt_version.to_string(),
            row,
            detail,
        ];
        fnv(parts.join("\u{1f}").into_bytes())
    }

    fn detail_json(&self) -> String {
        let mut reader_actions = self.reader_actions.clone();
        reader_actions.truncate(MAX_READER_ACTIONS);
        let mut quick_replies = self.quick_replies.clone();
        quick_replies.truncate(MAX_QUICK_REPLIES);
        serde_json::to_string(&Detail {
            v: 1,
            summary: self.summary.clone(),
            reader_actions,
            quick_replies,
            waiting_overdue: self.waiting_overdue,
            quote: self.quote.clone(),
            mail_only: !self.old_words,
        })
        .unwrap_or_default()
    }

    fn row_actions_json(&self) -> String {
        let mut a = self.row_actions.clone();
        a.truncate(MAX_ROW_ACTIONS);
        serde_json::to_string(&a).unwrap_or_else(|_| "[]".into())
    }

    /// The words the summaries' index keeps for it.
    fn fts_text(&self) -> (String, String) {
        let mut text = vec![];
        text.extend(self.short_summary.clone());
        text.extend(self.why.clone());
        if let Some(s) = &self.summary {
            text.push(s.lead.clone());
            text.extend(s.bullets.iter().cloned());
            text.extend(s.open_questions.iter().cloned());
            text.extend(s.settled.iter().cloned());
        }
        let facts = self.summary.iter().flat_map(|s| s.facts.iter()).map(|f| format!("{} {}", f.label, f.value)).collect::<Vec<_>>().join(" ");
        (text.join(" "), facts)
    }
}

impl Store {
    pub(crate) fn init_triage(&self) -> Result<()> {
        self.db.execute_batch(
            "CREATE TABLE IF NOT EXISTS thread_triage(a TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,conversation TEXT NOT NULL,
               rev INTEGER NOT NULL,content_hash TEXT NOT NULL,decided_from_entry TEXT,seen_upto TEXT,
               job TEXT NOT NULL,bucket TEXT NOT NULL,section TEXT,treatment TEXT NOT NULL,state TEXT NOT NULL,decided_by TEXT NOT NULL,
               confidence REAL NOT NULL DEFAULT 0,sure INTEGER NOT NULL DEFAULT 0,short_summary TEXT,due_date_ms INTEGER,
               due_date_only INTEGER NOT NULL DEFAULT 0,
               awaiting_reply INTEGER NOT NULL DEFAULT 0,why TEXT,prompt_injection INTEGER NOT NULL DEFAULT 0,model TEXT,
               prompt_version INTEGER NOT NULL DEFAULT 0,row_actions_json TEXT NOT NULL DEFAULT '[]',detail_json TEXT,
               updated_ms INTEGER NOT NULL,PRIMARY KEY(a,conversation));
             CREATE INDEX IF NOT EXISTS thread_triage_rev ON thread_triage(rev);
             CREATE INDEX IF NOT EXISTS thread_triage_state ON thread_triage(state,updated_ms);
             CREATE TABLE IF NOT EXISTS thread_triage_history(id INTEGER PRIMARY KEY AUTOINCREMENT,a TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
               conversation TEXT NOT NULL,rev INTEGER NOT NULL,at_ms INTEGER NOT NULL,record_json TEXT NOT NULL);
             CREATE INDEX IF NOT EXISTS thread_triage_history_conv ON thread_triage_history(a,conversation,id);
             CREATE TABLE IF NOT EXISTS triage_overrides(a TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,conversation TEXT NOT NULL,
               bucket TEXT,section TEXT,treatment TEXT,upto_ms INTEGER,revision INTEGER NOT NULL DEFAULT 0,deleted INTEGER NOT NULL DEFAULT 0,
               at_ms INTEGER NOT NULL,PRIMARY KEY(a,conversation)) WITHOUT ROWID;
             CREATE TABLE IF NOT EXISTS triage_sender_rules(a TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,sender TEXT NOT NULL,shape TEXT NOT NULL DEFAULT '',
               job TEXT,bucket TEXT,section TEXT,treatment TEXT,source TEXT NOT NULL DEFAULT 'user',hits INTEGER NOT NULL DEFAULT 0,
               revision INTEGER NOT NULL DEFAULT 0,deleted INTEGER NOT NULL DEFAULT 0,at_ms INTEGER NOT NULL,PRIMARY KEY(a,sender,shape)) WITHOUT ROWID;
             CREATE TABLE IF NOT EXISTS triage_learning(a TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,sender TEXT NOT NULL,signal TEXT NOT NULL,
               n INTEGER NOT NULL DEFAULT 0,offered_ms INTEGER,last_ms INTEGER NOT NULL,PRIMARY KEY(a,sender,signal)) WITHOUT ROWID;
             CREATE TABLE IF NOT EXISTS triage_usage(day INTEGER NOT NULL,lane TEXT NOT NULL,provider TEXT NOT NULL DEFAULT '',model TEXT NOT NULL DEFAULT '',
               requests INTEGER NOT NULL DEFAULT 0,tokens_in INTEGER NOT NULL DEFAULT 0,tokens_out INTEGER NOT NULL DEFAULT 0,reserved INTEGER NOT NULL DEFAULT 0,
               cost_microusd INTEGER NOT NULL DEFAULT 0,PRIMARY KEY(day,lane,provider,model)) WITHOUT ROWID;
             CREATE TABLE IF NOT EXISTS ai_provider_config(id INTEGER PRIMARY KEY,config_json TEXT NOT NULL,updated_ms INTEGER NOT NULL);
             CREATE TABLE IF NOT EXISTS ai_chat_sessions(id TEXT PRIMARY KEY,title TEXT NOT NULL,scope_json TEXT NOT NULL,created_ms INTEGER NOT NULL,updated_ms INTEGER NOT NULL);
             CREATE TABLE IF NOT EXISTS ai_chat_messages(id TEXT PRIMARY KEY,session_id TEXT NOT NULL REFERENCES ai_chat_sessions(id) ON DELETE CASCADE,
               seq INTEGER NOT NULL,role TEXT NOT NULL,text TEXT NOT NULL,scope_json TEXT NOT NULL,citations_json TEXT NOT NULL DEFAULT '[]',
               proposals_json TEXT NOT NULL DEFAULT '[]',status TEXT NOT NULL,model TEXT,created_ms INTEGER NOT NULL);
             CREATE INDEX IF NOT EXISTS ai_chat_messages_session ON ai_chat_messages(session_id,seq);
             CREATE TABLE IF NOT EXISTS triage_queue(a TEXT NOT NULL,conversation TEXT NOT NULL,priority INTEGER NOT NULL,reason TEXT NOT NULL,
               enqueued_ms INTEGER NOT NULL,attempts INTEGER NOT NULL DEFAULT 0,not_before_ms INTEGER NOT NULL DEFAULT 0,PRIMARY KEY(a,conversation)) WITHOUT ROWID;
             CREATE INDEX IF NOT EXISTS triage_queue_next ON triage_queue(priority,enqueued_ms);
             CREATE TABLE IF NOT EXISTS ai_thread_held(a TEXT NOT NULL,conversation TEXT NOT NULL,dest TEXT NOT NULL,until_ms INTEGER NOT NULL,PRIMARY KEY(a,conversation)) WITHOUT ROWID;
             CREATE VIRTUAL TABLE IF NOT EXISTS triage_fts USING fts5(summary,facts,content='',contentless_delete=1,tokenize='unicode61 remove_diacritics 2',prefix='2 3');",
        )?;
        // Schema v29 additive migration: add `due_date_only` to existing v28 `thread_triage` tables.
        if !self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('thread_triage') WHERE name='due_date_only')",
            [],
            |r| r.get::<_, bool>(0),
        )? {
            self.db.execute_batch("ALTER TABLE thread_triage ADD COLUMN due_date_only INTEGER NOT NULL DEFAULT 0")?;
        }
        // Once: the last answer written by a build that read drafts as mail (`chat_messages_to_send`).
        self.db.execute_batch(&format!(
            "CREATE TABLE IF NOT EXISTS draft_migration(name TEXT PRIMARY KEY);
             INSERT INTO draft_migration SELECT '{OLD_ANSWERS}'||(SELECT coalesce(max(created_ms),0) FROM ai_chat_messages) WHERE NOT EXISTS(SELECT 1 FROM draft_migration WHERE name LIKE '{OLD_ANSWERS}%');"
        ))?;
        // The summaries' index is derived: rebuilt whole when a repair left it empty.
        let indexed: i64 = self.db.query_row("SELECT count(*) FROM triage_fts", [], |r| r.get(0))?;
        if indexed == 0 && self.db.query_row("SELECT EXISTS(SELECT 1 FROM thread_triage)", [], |r| r.get::<_, bool>(0))? {
            self.rebuild_triage_fts()?;
        }
        Ok(())
    }

    /// Index every kept decision's words again (`triage_fts`).
    pub fn rebuild_triage_fts(&self) -> Result<()> {
        let tx = self.db.unchecked_transaction()?;
        tx.execute("DELETE FROM triage_fts", [])?;
        let rows: Vec<(i64, String, String)> = {
            let mut st = tx.prepare("SELECT rowid,a,conversation FROM thread_triage")?;
            st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<rusqlite::Result<_>>()?
        };
        for (rowid, a, c) in rows {
            if let Some(rec) = read_record(&tx, &a, &c)? {
                let (text, facts) = rec.fts_text();
                tx.execute("INSERT INTO triage_fts(rowid,summary,facts) VALUES(?1,?2,?3)", params![rowid, text, facts])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    // ----- thread_triage -----

    /// Keep a decision for one conversation. `expect_rev`: the row's revision the writer read
    /// (0 for none); another one by now refuses it. Marks the conversation for the projection.
    pub fn put_thread_triage(&mut self, rec: &TriageRecord, expect_rev: Option<u64>, now_ms: i64) -> Result<TriageCommit> {
        let tx = self.db.transaction()?;
        let commit = decide(&tx, rec, expect_rev, now_ms)?;
        if matches!(commit, TriageCommit::Written { .. }) && self.indexed {
            tx.execute("INSERT OR IGNORE INTO projection_dirty(a,id) VALUES(?1,?2)", params![rec.account, rec.conversation])?;
            Self::publish(&tx, false)?;
        }
        tx.commit()?;
        Ok(commit)
    }
    /// Several decisions in one write, published once with whatever else waits to be: the list moves on
    /// once for all of them. Each with the revision it was decided on.
    pub fn put_thread_triages(&mut self, recs: &[(TriageRecord, u64)], now_ms: i64) -> Result<Vec<TriageCommit>> {
        let tx = self.db.transaction()?;
        let mut out = Vec::with_capacity(recs.len());
        for (rec, rev) in recs {
            let commit = decide(&tx, rec, Some(*rev), now_ms)?;
            if matches!(commit, TriageCommit::Written { .. }) && self.indexed {
                tx.execute("INSERT OR IGNORE INTO projection_dirty(a,id) VALUES(?1,?2)", params![rec.account, rec.conversation])?;
            }
            out.push(commit);
        }
        if self.indexed {
            Self::publish(&tx, false)?;
        }
        tx.commit()?;
        Ok(out)
    }

    /// Mark decisions stale (new mail came): they keep placing the conversation until decided
    /// again. Answers how many changed.
    pub fn mark_triage_stale(&mut self, keys: &[(String, String)], now_ms: i64) -> Result<usize> {
        let tx = self.db.transaction()?;
        let mut n = 0;
        for (a, c) in keys {
            n += tx.execute("UPDATE thread_triage SET state='stale',updated_ms=?3 WHERE a=?1 AND conversation=?2 AND state IN ('ready','seeded')", params![a, c, now_ms])?;
        }
        tx.commit()?;
        Ok(n)
    }

    /// Whether there is an account of this id.
    pub fn has_account(&self, id: &str) -> Result<bool> {
        Ok(self.db.prepare_cached("SELECT EXISTS(SELECT 1 FROM accounts WHERE id=?1)")?.query_row([id], |r| r.get(0))?)
    }

    /// Mark stale the decisions made on this device that were still waiting for a model
    /// (`seeded`, no model named), so turning AI on covers mail sorted before. Mail suspected of
    /// prompt injection stays as it is: it never goes to a model. Answers how many changed.
    pub fn mark_local_triage_stale(&mut self, now_ms: i64) -> Result<usize> {
        if !self.has_table("thread_triage")? {
            return Ok(0);
        }
        Ok(self.db.execute("UPDATE thread_triage SET state='stale',updated_ms=?1 WHERE state='seeded' AND model IS NULL AND prompt_injection=0", params![now_ms])?)
    }

    /// What stands where it does for this reason (`why`) is due as mail sorted by older rules is
    /// (`outdated_triage_targets`), and is written anew even where nothing changes. Answers how many.
    pub fn sort_again_what(&self, why: &str) -> Result<usize> {
        if !self.has_table("thread_triage")? {
            return Ok(0);
        }
        Ok(self.db.execute("UPDATE thread_triage SET prompt_version=0,content_hash='' WHERE why=?1 AND model IS NULL", params![why])?)
    }

    /// When a new non-me message arrives on a conversation currently in `HomeSection::WaitingOn`,
    /// transition it out of `WaitingOn` into `HomeSection::NeedsYou`, clear `awaiting_reply` and
    /// `waiting_overdue`, and mark it `Stale` for fresh triage. Answers whether anything changed.
    pub fn clear_waiting_on_on_reply(&mut self, account: &str, conversation: &str, now_ms: i64) -> Result<bool> {
        if !self.has_table("thread_triage")? {
            return Ok(false);
        }
        let tx = self.db.transaction()?;
        let mut changed = false;

        let over_changed = tx.execute(
            "UPDATE triage_overrides SET section='needs_you',revision=revision+1,at_ms=?3
             WHERE a=?1 AND conversation=?2 AND deleted=0 AND section='waiting_on'",
            params![account, conversation, now_ms],
        )?;
        if over_changed > 0 {
            changed = true;
        }

        if let Some(mut rec) = read_record(&tx, account, conversation)?
            && (rec.section == Some(HomeSection::WaitingOn) || rec.awaiting_reply || rec.waiting_overdue)
        {
            if rec.bucket == SidebarBucket::Home && rec.section == Some(HomeSection::WaitingOn) {
                rec.section = Some(HomeSection::NeedsYou);
            }
            rec.awaiting_reply = false;
            rec.waiting_overdue = false;
            rec.state = TriageState::Stale;
            rec.decided_from_entry = None;
            put_record(&tx, &rec, None, now_ms)?;
            changed = true;
        }

        if changed {
            tx.execute(
                "DELETE FROM ai_thread_held WHERE a=?1 AND conversation=?2 AND dest='waiting_on'",
                params![account, conversation],
            )?;
            if self.indexed {
                tx.execute(
                    "INSERT OR IGNORE INTO projection_dirty(a,id) VALUES(?1,?2)",
                    params![account, conversation],
                )?;
                Self::publish(&tx, false)?;
            }
        }
        tx.commit()?;
        Ok(changed)
    }

    /// The newest triage revision committed (0 for none).
    pub fn triage_rev(&self) -> Result<u64> {
        if !self.has_table("thread_triage")? {
            return Ok(0);
        }
        Ok(self.db.prepare_cached("SELECT coalesce(max(rev),0) FROM thread_triage")?.query_row([], |r| r.get::<_, i64>(0))?.max(0) as u64)
    }

    /// A conversation's kept decision as written (no overrides applied), with its revision.
    pub fn triage_record(&self, a: &str, c: &str) -> Result<Option<(TriageRecord, u64)>> {
        if !self.has_table("thread_triage")? {
            return Ok(None);
        }
        let rev: Option<i64> = self.db.prepare_cached("SELECT rev FROM thread_triage WHERE a=?1 AND conversation=?2")?.query_row(params![a, c], |r| r.get(0)).optional()?;
        let Some(rev) = rev else { return Ok(None) };
        Ok(read_record(&self.db, a, c)?.map(|r| (r, rev.max(0) as u64)))
    }

    /// A conversation's newest message that isn't a draft (the input a decision is fenced on).
    pub fn triage_input_entry(&self, a: &str, c: &str) -> Result<Option<String>> {
        newest_entry(&self.db, a, c)
    }

    /// The reader's triage: the decision with the person's moves applied and the placement the
    /// list shows. None when there is neither a decision nor a move.
    pub fn thread_triage(&self, a: &str, c: &str) -> Result<Option<ThreadTriage>> {
        if !self.has_table("thread_triage")? {
            return Ok(None);
        }
        let rec = self.triage_record(a, c)?;
        let over = self.triage_override(a, c)?;
        if rec.is_none() && over.is_none() {
            return Ok(None);
        }
        let place = self.placement(a, c)?;
        let (rec, rev) = rec.unwrap_or_else(|| (TriageRecord { state: TriageState::Pending, ..TriageRecord::default() }, 0));
        let row = effective_row(&rec, rev, over.as_ref(), place);
        Ok(Some(
            ThreadTriage {
                row,
                summary: rec.summary.clone(),
                reader_actions: rec.reader_actions.clone(),
                quick_replies: rec.quick_replies.clone(),
                confidence: rec.confidence,
                sure: rec.sure,
                prompt_injection_suspected: rec.prompt_injection_suspected,
                model: rec.model.clone(),
            }
            .normalized(),
        ))
    }

    /// `thread_triage` for whatever goes to an AI: without a summary that may tell of a draft.
    pub fn thread_triage_to_send(&self, a: &str, c: &str) -> Result<Option<ThreadTriage>> {
        let mut triage = self.thread_triage(a, c)?;
        if let Some(t) = &mut triage
            && self.triage_record(a, c)?.is_some_and(|(r, _)| r.old_words)
        {
            t.summary = None;
            t.row.short_summary = None;
        }
        Ok(triage)
    }

    /// Rows' triage for a page of conversations, in one read per table (the list's batch).
    pub fn triage_rows(&self, keys: &[(String, String)]) -> Result<HashMap<(String, String), ThreadTriageRow>> {
        let mut out = HashMap::new();
        if keys.is_empty() || !self.has_table("thread_triage")? {
            return Ok(out);
        }
        let json = serde_json::to_string(keys).map_err(|_| Error::Invalid("conversation keys"))?;
        let mut recs: HashMap<(String, String), (TriageRecord, u64)> = HashMap::new();
        {
            let mut st = self.db.prepare_cached(&format!("SELECT {RECORD_COLUMNS} FROM json_each(?1) k CROSS JOIN thread_triage t ON (t.a,t.conversation)=(k.value->>0,k.value->>1)"))?;
            let rows = st.query_map([&json], |r| Ok((record_from_row(r)?, r.get::<_, i64>(23)?)))?;
            for row in rows {
                let (rec, rev) = row?;
                recs.insert((rec.account.clone(), rec.conversation.clone()), (rec, rev.max(0) as u64));
            }
        }
        let mut overs: HashMap<(String, String), TriageOverride> = HashMap::new();
        {
            let mut st = self.db.prepare_cached("SELECT o.a,o.conversation,o.bucket,o.section,o.treatment,o.revision,o.at_ms FROM json_each(?1) k CROSS JOIN triage_overrides o ON (o.a,o.conversation)=(k.value->>0,k.value->>1) WHERE o.deleted=0")?;
            for row in st.query_map([&json], |r| Ok(((r.get::<_, String>(0)?, r.get::<_, String>(1)?), override_from_row(r, 2)?)))? {
                let (k, o) = row?;
                overs.insert(k, o);
            }
        }
        let mut places: HashMap<(String, String), Placement> = HashMap::new();
        {
            let mut st = self.db.prepare_cached(&format!(
                "SELECT s.a,s.id,s.scope,s.kind FROM json_each(?1) k CROSS JOIN scope_slot s ON s.a=k.value->>0 AND s.id=k.value->>1 WHERE s.scope IN ('{HOME_SCOPE}','{BUCKET_RECORDS}','{BUCKET_NEWSLETTERS}','{BUCKET_EVERYTHING_ELSE}')"
            ))?;
            for row in st.query_map([&json], |r| Ok(((r.get::<_, String>(0)?, r.get::<_, String>(1)?), r.get::<_, String>(2)?, r.get::<_, String>(3)?)))? {
                let (k, scope, kind) = row?;
                let p = Placement::of(&scope, &kind);
                // Home wins over Records when a conversation is both (an inbox receipt moved home).
                if p.is_some() && (places.get(&k).is_none() || scope == HOME_SCOPE) {
                    places.insert(k, p.unwrap_or_default());
                }
            }
        }
        for k in keys {
            let rec = recs.remove(k);
            let over = overs.remove(k);
            if rec.is_none() && over.is_none() {
                continue;
            }
            let (rec, rev) = rec.unwrap_or_else(|| (TriageRecord { state: TriageState::Pending, ..TriageRecord::default() }, 0));
            out.insert(k.clone(), effective_row(&rec, rev, over.as_ref(), places.get(k).copied()));
        }
        Ok(out)
    }

    /// Extracted hero facts (`detail_json.summary.hero`) for a batch of conversation keys.
    /// Excludes rows flagged for prompt injection.
    pub fn triage_hero_facts(&self, keys: &[(String, String)]) -> Result<Vec<(inbox_api::Key, HeroFact)>> {
        if keys.is_empty() || !self.has_table("thread_triage")? {
            return Ok(vec![]);
        }
        let json = serde_json::to_string(keys).map_err(|_| Error::Invalid("conversation keys"))?;
        let mut st = self.db.prepare_cached(
            "SELECT t.a, t.conversation, json_extract(t.detail_json, '$.summary.hero')
             FROM json_each(?1) k
             CROSS JOIN thread_triage t ON (t.a, t.conversation) = (k.value->>0, k.value->>1)
             WHERE t.prompt_injection = 0
               AND t.detail_json IS NOT NULL
               AND instr(t.detail_json, '\"hero\"') > 0",
        )?;
        let mut out = Vec::new();
        for row in st.query_map([&json], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, Option<String>>(2)?))
        })? {
            let (a, conv, hero_json) = row?;
            if let Some(hero) = hero_json.and_then(|h| serde_json::from_str::<HeroFact>(&h).ok()) {
                out.push((inbox_api::Key::new(a, conv), hero));
            }
        }
        Ok(out)
    }

    /// Where the projection lists a conversation now (Home section or bucket), if anywhere.
    fn placement(&self, a: &str, c: &str) -> Result<Option<Placement>> {
        let mut st = self.db.prepare_cached(&format!(
            "SELECT scope,kind FROM scope_slot WHERE a=?1 AND id=?2 AND scope IN ('{HOME_SCOPE}','{BUCKET_RECORDS}','{BUCKET_NEWSLETTERS}','{BUCKET_EVERYTHING_ELSE}') ORDER BY scope='{HOME_SCOPE}' DESC LIMIT 1"
        ))?;
        Ok(st.query_row(params![a, c], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))).optional()?.and_then(|(s, k)| Placement::of(&s, &k)))
    }

    // ----- triage_overrides -----

    /// Keep the person's move (Precious). All of bucket, section and treatment None takes the
    /// move back (a tombstone, so an older replica can't bring it back). With `remember_sender`
    /// it is also kept as the sender's rule. Republishes the conversation.
    pub fn set_triage_override(&mut self, fb: &TriageFeedback, now_ms: i64) -> Result<()> {
        let (a, c) = (&fb.thread_key.account, &fb.thread_key.id);
        let own = if fb.remember_sender { self.own_addresses(a).unwrap_or_default() } else { vec![] };
        let tx = self.db.transaction()?;
        let clear = fb.bucket.is_none() && fb.section.is_none() && fb.treatment.is_none();
        // A Home section implies Home; a bucket other than Home has no section.
        let bucket = fb.bucket.or(fb.section.map(|_| SidebarBucket::Home));
        let section = if bucket.is_some_and(|b| b != SidebarBucket::Home) { None } else { fb.section };
        tx.execute(
            "INSERT INTO triage_overrides(a,conversation,bucket,section,treatment,upto_ms,revision,deleted,at_ms) VALUES(?1,?2,?3,?4,?5,?6,1,?7,?6)
             ON CONFLICT(a,conversation) DO UPDATE SET bucket=excluded.bucket,section=excluded.section,treatment=excluded.treatment,upto_ms=excluded.upto_ms,revision=revision+1,deleted=excluded.deleted,at_ms=excluded.at_ms",
            params![a, c, bucket.map(SidebarBucket::slug), section.map(HomeSection::slug), fb.treatment.map(Treatment::slug), now_ms, clear],
        )?;
        if fb.remember_sender
            && !clear
            && let Some(sender) = conversation_sender(&tx, a, c, &own)?
        {
            put_rule(&tx, &SenderRule { account: a.clone(), sender, shape: String::new(), job: None, bucket, section, treatment: fb.treatment, source: "user".into(), hits: 0, at_ms: now_ms })?;
        }
        if self.indexed {
            tx.execute("INSERT OR IGNORE INTO projection_dirty(a,id) VALUES(?1,?2)", params![a, c])?;
            Self::publish(&tx, false)?;
        }
        tx.commit()?;
        Ok(())
    }

    /// What the person files by hand, all of it or none: every conversation there, and with
    /// `remember_sender` the first one's sender from now on. Answers what undoes it
    /// (`take_back_triage`), as it all was before.
    pub fn file_triage(&mut self, file: &TriageFile, now_ms: i64) -> Result<TriageFiled> {
        let Some(first) = file.keys.first() else { return Ok(TriageFiled::default()) };
        let stood = self.thread_triage(&first.account, &first.id)?.map(|t| TriagePlace { bucket: Some(t.row.bucket), section: t.row.section });
        let to = file.to.kept();
        let own = if file.remember_sender { self.own_addresses(&first.account).unwrap_or_default() } else { vec![] };
        let tx = self.db.transaction()?;
        let mut back = TriageTakeBack { from: to, moves: Vec::with_capacity(file.keys.len()), rule: None };
        for key in &file.keys {
            // One that's gone (deleted on another device meanwhile) isn't moved, nor counted as if it was.
            if !tx.prepare_cached("SELECT EXISTS(SELECT 1 FROM conversations WHERE a=?1 AND id=?2)")?.query_row(params![key.account, key.id], |r| r.get::<_, bool>(0))? {
                continue;
            }
            let was = live_override(&tx, key)?.unwrap_or_default();
            back.moves.push(TriageMoveBack { key: key.clone(), to: TriagePlace { bucket: was.bucket, section: was.section }, treatment: was.treatment });
            put_override(&tx, key, to, None, now_ms)?;
            if self.indexed {
                tx.prepare_cached("INSERT OR IGNORE INTO projection_dirty(a,id) VALUES(?1,?2)")?.execute(params![key.account, key.id])?;
            }
        }
        if file.remember_sender
            && let Some(sender) = conversation_sender(&tx, &first.account, &first.id, &own)?
        {
            let was = tx
                .prepare_cached("SELECT job,bucket,section,treatment,source,hits FROM triage_sender_rules WHERE a=?1 AND sender=?2 AND shape='' AND deleted=0")?
                .query_row(params![first.account, sender], |r| {
                    let slug = |at: usize| r.get::<_, Option<String>>(at);
                    Ok(TriageRuleWas {
                        job: slug(0)?.as_deref().and_then(AplosJob::from_slug),
                        place: TriagePlace { bucket: slug(1)?.as_deref().and_then(SidebarBucket::from_slug), section: slug(2)?.as_deref().and_then(HomeSection::from_slug) },
                        treatment: slug(3)?.as_deref().and_then(Treatment::from_slug),
                        source: r.get(4)?,
                        hits: r.get::<_, i64>(5)?.max(0) as u64,
                    })
                })
                .optional()?;
            put_rule(&tx, &SenderRule { account: first.account.clone(), sender: sender.clone(), shape: String::new(), job: None, bucket: to.bucket, section: to.section, treatment: None, source: "user".into(), hits: 0, at_ms: now_ms })?;
            back.rule = Some(TriageRuleBack { account: first.account.clone(), sender, was });
        }
        if self.indexed {
            Self::publish(&tx, false)?;
        }
        tx.commit()?;
        Ok(TriageFiled { back, stood })
    }

    /// Undo of a filing, all of it or none: every conversation back to where the person had it before,
    /// or to what sorts the mail, and the sender's rule as it was. One moved again since (another
    /// device, another choice) isn't where the filing put it any more: it stays, and is answered. A
    /// rule changed since stays too.
    pub fn take_back_triage(&mut self, back: &TriageTakeBack, now_ms: i64) -> Result<Vec<inbox_api::Key>> {
        let from = back.from.kept();
        let tx = self.db.transaction()?;
        let mut left = Vec::new();
        for m in &back.moves {
            if live_override(&tx, &m.key)?.map(|o| TriagePlace { bucket: o.bucket, section: o.section }) != Some(from) {
                left.push(m.key.clone());
                continue;
            }
            put_override(&tx, &m.key, m.to.kept(), m.treatment, now_ms)?;
            if self.indexed {
                tx.prepare_cached("INSERT OR IGNORE INTO projection_dirty(a,id) VALUES(?1,?2)")?.execute(params![m.key.account, m.key.id])?;
            }
        }
        if let Some(r) = &back.rule {
            let sender = r.sender.trim().to_lowercase();
            let now: Option<(Option<String>, Option<String>)> = tx
                .prepare_cached("SELECT bucket,section FROM triage_sender_rules WHERE a=?1 AND sender=?2 AND shape='' AND source='user' AND deleted=0")?
                .query_row(params![r.account, sender], |row| Ok((row.get(0)?, row.get(1)?)))
                .optional()?;
            if now == Some((from.bucket.map(|b| b.slug().to_owned()), from.section.map(|s| s.slug().to_owned()))) {
                match &r.was {
                    Some(was) => {
                        let rule = SenderRule { account: r.account.clone(), sender, shape: String::new(), job: was.job, bucket: was.place.bucket, section: was.place.section, treatment: was.treatment, source: was.source.clone(), hits: was.hits, at_ms: now_ms };
                        put_rule(&tx, &rule)?;
                    }
                    None => {
                        tx.execute("UPDATE triage_sender_rules SET deleted=1,revision=revision+1,at_ms=?3 WHERE a=?1 AND sender=?2 AND shape=''", params![r.account, sender, now_ms])?;
                    }
                }
            }
        }
        if self.indexed {
            Self::publish(&tx, false)?;
        }
        tx.commit()?;
        Ok(left)
    }

    /// The person's live move of a conversation, if any.
    pub fn triage_override(&self, a: &str, c: &str) -> Result<Option<TriageOverride>> {
        if !self.has_table("triage_overrides")? {
            return Ok(None);
        }
        Ok(self
            .db
            .prepare_cached("SELECT bucket,section,treatment,revision,at_ms FROM triage_overrides WHERE a=?1 AND conversation=?2 AND deleted=0")?
            .query_row(params![a, c], |r| override_from_row(r, 0))
            .optional()?)
    }

    /// Point a conversation's override, decision and hold at another id (a thread merge or a
    /// re-key, in the caller's transaction): the newer override wins when both have one.
    pub fn repoint_triage(tx: &Transaction<'_>, a: &str, from: &str, to: &str) -> Result<()> {
        tx.execute(
            "INSERT INTO triage_overrides(a,conversation,bucket,section,treatment,upto_ms,revision,deleted,at_ms)
             SELECT a,?3,bucket,section,treatment,upto_ms,revision,deleted,at_ms FROM triage_overrides WHERE a=?1 AND conversation=?2
             ON CONFLICT(a,conversation) DO UPDATE SET bucket=excluded.bucket,section=excluded.section,treatment=excluded.treatment,upto_ms=excluded.upto_ms,
               revision=max(revision,excluded.revision)+1,deleted=excluded.deleted,at_ms=excluded.at_ms WHERE excluded.at_ms>at_ms",
            params![a, from, to],
        )?;
        tx.execute("DELETE FROM triage_overrides WHERE a=?1 AND conversation=?2", params![a, from])?;
        tx.execute("UPDATE OR IGNORE thread_triage SET conversation=?3,state='stale' WHERE a=?1 AND conversation=?2", params![a, from, to])?;
        tx.execute("DELETE FROM thread_triage WHERE a=?1 AND conversation=?2", params![a, from])?;
        tx.execute("DELETE FROM ai_thread_held WHERE a=?1 AND conversation=?2", params![a, from])?;
        Ok(())
    }

    // ----- triage_sender_rules -----

    /// Keep a sender rule (Precious): replaced in place, its revision raised.
    pub fn put_sender_rule(&mut self, rule: &SenderRule) -> Result<()> {
        let tx = self.db.transaction()?;
        put_rule(&tx, rule)?;
        tx.commit()?;
        Ok(())
    }

    /// The rule for a sender's mail of one shape, else for all of it. What the person said of where it
    /// goes comes before anything learned, and of what they said the latest.
    pub fn sender_rule(&self, a: &str, sender: &str, shape: &str) -> Result<Option<SenderRule>> {
        const SAID: &str = "source IN ('user','accepted_offer') AND (bucket IS NOT NULL OR job IS NOT NULL)";
        self.rule_where(a, sender, shape, &format!("shape IN (?3,'') AND deleted=0 ORDER BY {SAID} DESC,CASE WHEN {SAID} THEN at_ms END DESC,shape=''"))
    }

    /// The rule kept for a sender's mail of exactly this shape, whatever else is kept of them.
    pub fn sender_rule_of(&self, a: &str, sender: &str, shape: &str) -> Result<Option<SenderRule>> {
        self.rule_where(a, sender, shape, "shape=?3 AND deleted=0")
    }

    fn rule_where(&self, a: &str, sender: &str, shape: &str, which: &str) -> Result<Option<SenderRule>> {
        if !self.has_table("triage_sender_rules")? {
            return Ok(None);
        }
        let sender = sender.trim().to_lowercase();
        Ok(self
            .db
            .prepare_cached(&format!("SELECT a,sender,shape,job,bucket,section,treatment,source,hits,at_ms FROM triage_sender_rules WHERE a=?1 AND sender=?2 AND {which} LIMIT 1"))?
            .query_row(params![a, sender, shape], |r| {
                Ok(SenderRule {
                    account: r.get(0)?,
                    sender: r.get(1)?,
                    shape: r.get(2)?,
                    job: r.get::<_, Option<String>>(3)?.as_deref().and_then(AplosJob::from_slug),
                    bucket: r.get::<_, Option<String>>(4)?.as_deref().and_then(SidebarBucket::from_slug),
                    section: r.get::<_, Option<String>>(5)?.as_deref().and_then(HomeSection::from_slug),
                    treatment: r.get::<_, Option<String>>(6)?.as_deref().and_then(Treatment::from_slug),
                    source: r.get(7)?,
                    hits: r.get::<_, i64>(8)?.max(0) as u64,
                    at_ms: r.get(9)?,
                })
            })
            .optional()?)
    }

    /// Take a sender rule back (a tombstone). Answers whether there was one.
    pub fn delete_sender_rule(&mut self, a: &str, sender: &str, shape: &str, now_ms: i64) -> Result<bool> {
        Ok(self.db.execute(
            "UPDATE triage_sender_rules SET deleted=1,revision=revision+1,at_ms=?4 WHERE a=?1 AND sender=?2 AND shape=?3 AND deleted=0",
            params![a, sender.trim().to_lowercase(), shape, now_ms],
        )? > 0)
    }

    /// List all live (non-deleted) sender rules for Settings → AI, user-saved rules first then
    /// newest first.
    pub fn list_triage_sender_rules(&self) -> Result<Vec<TriageSenderRuleView>> {
        if !self.has_table("triage_sender_rules")? {
            return Ok(vec![]);
        }
        let mut st = self.db.prepare_cached(
            "SELECT a,sender,shape,bucket,section,source,hits,at_ms
             FROM triage_sender_rules
             WHERE deleted=0
             ORDER BY (source='user') DESC, at_ms DESC, a, sender, shape",
        )?;
        Ok(st
            .query_map([], |r| {
                let bucket = r
                    .get::<_, Option<String>>(3)?
                    .as_deref()
                    .and_then(SidebarBucket::from_slug)
                    .unwrap_or(SidebarBucket::Home);
                let section = if bucket == SidebarBucket::Home {
                    r.get::<_, Option<String>>(4)?.as_deref().and_then(HomeSection::from_slug)
                } else {
                    None
                };
                Ok(TriageSenderRuleView {
                    account: r.get(0)?,
                    sender: r.get(1)?,
                    shape: r.get(2)?,
                    bucket,
                    section,
                    source: r.get(5)?,
                    hits: u32::try_from(r.get::<_, i64>(6)?.max(0)).unwrap_or(u32::MAX),
                    updated_ms: r.get(7)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// Soft-delete one sender rule (`deleted = 1, revision = revision + 1, at_ms = now_ms`).
    pub fn delete_triage_sender_rule(&mut self, account: &str, sender: &str, shape: &str, now_ms: i64) -> Result<bool> {
        if !self.has_table("triage_sender_rules")? {
            return Ok(false);
        }
        self.delete_sender_rule(account, sender, shape, now_ms)
    }

    // ----- triage_learning -----

    /// Count one learning signal (\"see_full\", \"cleared_unread\") for a conversation's sender.
    /// Answers the count now and whether it just reached `LEARNING_OFFER_AT` (offer the rule
    /// once: the offer is remembered).
    pub fn record_triage_signal(&mut self, a: &str, c: &str, signal: &str, now_ms: i64) -> Result<(u32, bool)> {
        let own = self.own_addresses(a).unwrap_or_default();
        let tx = self.db.transaction()?;
        let Some(sender) = conversation_sender(&tx, a, c, &own)? else {
            return Ok((0, false));
        };
        tx.execute(
            "INSERT INTO triage_learning(a,sender,signal,n,last_ms) VALUES(?1,?2,?3,1,?4) ON CONFLICT(a,sender,signal) DO UPDATE SET n=n+1,last_ms=excluded.last_ms",
            params![a, sender, signal, now_ms],
        )?;
        let (n, offered): (i64, Option<i64>) = tx.query_row("SELECT n,offered_ms FROM triage_learning WHERE a=?1 AND sender=?2 AND signal=?3", params![a, sender, signal], |r| Ok((r.get(0)?, r.get(1)?)))?;
        let offer = offered.is_none() && n >= i64::from(LEARNING_OFFER_AT);
        if offer {
            tx.execute("UPDATE triage_learning SET offered_ms=?4 WHERE a=?1 AND sender=?2 AND signal=?3", params![a, sender, signal, now_ms])?;
        }
        tx.commit()?;
        Ok((u32::try_from(n.max(0)).unwrap_or(u32::MAX), offer))
    }

    // ----- triage_usage -----

    /// Reserve tokens for a request before it is sent: refused (false) when the day's spend and
    /// reservations would pass `cap`. Settle with `settle_ai_tokens`.
    pub fn reserve_ai_tokens(&mut self, now_ms: i64, lane: &str, tokens: u64, cap: u64) -> Result<bool> {
        let day = usage_day(now_ms);
        let tx = self.db.transaction()?;
        let spent: i64 = tx.query_row("SELECT coalesce(sum(tokens_in+tokens_out+reserved),0) FROM triage_usage WHERE day=?1 AND provider<>'apple_intelligence'", [day], |r| r.get(0))?;
        let tokens = i64::try_from(tokens).unwrap_or(i64::MAX);
        if spent.saturating_add(tokens) > i64::try_from(cap).unwrap_or(i64::MAX) {
            return Ok(false);
        }
        tx.execute(
            "INSERT INTO triage_usage(day,lane,provider,model,reserved) VALUES(?1,?2,'','',?3) ON CONFLICT(day,lane,provider,model) DO UPDATE SET reserved=reserved+excluded.reserved",
            params![day, lane, tokens],
        )?;
        tx.commit()?;
        Ok(true)
    }

    /// Settle a reservation with what the provider reported (kept in its own transaction the
    /// moment the answer arrives, before it is checked: a crash can't undercount).
    #[allow(clippy::too_many_arguments, reason = "one ledger row's fields")]
    pub fn settle_ai_tokens(&mut self, now_ms: i64, lane: &str, provider: &str, model: &str, reserved: u64, tokens_in: u64, tokens_out: u64, cost_microusd: u64) -> Result<()> {
        let day = usage_day(now_ms);
        let as_i = |v: u64| i64::try_from(v).unwrap_or(i64::MAX);
        let tx = self.db.transaction()?;
        tx.execute("UPDATE triage_usage SET reserved=max(0,reserved-?3) WHERE day=?1 AND lane=?2 AND provider='' AND model=''", params![day, lane, as_i(reserved)])?;
        tx.execute(
            "INSERT INTO triage_usage(day,lane,provider,model,requests,tokens_in,tokens_out,cost_microusd) VALUES(?1,?2,?3,?4,1,?5,?6,?7)
             ON CONFLICT(day,lane,provider,model) DO UPDATE SET requests=requests+1,tokens_in=tokens_in+excluded.tokens_in,tokens_out=tokens_out+excluded.tokens_out,cost_microusd=cost_microusd+excluded.cost_microusd",
            params![day, lane, provider, model, as_i(tokens_in), as_i(tokens_out), as_i(cost_microusd)],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Give back what was set aside for something that asked no provider after all.
    pub fn release_ai_tokens(&mut self, now_ms: i64, lane: &str, reserved: u64) -> Result<()> {
        let reserved = i64::try_from(reserved).unwrap_or(i64::MAX);
        self.db.execute("UPDATE triage_usage SET reserved=max(0,reserved-?3) WHERE day=?1 AND lane=?2 AND provider='' AND model=''", params![usage_day(now_ms), lane, reserved])?;
        Ok(())
    }

    /// Give back what was still set aside when the engine last stopped: nobody asks for it any more.
    pub fn release_stale_ai_tokens(&mut self) -> Result<()> {
        if self.has_table("triage_usage")? {
            self.db.execute("UPDATE triage_usage SET reserved=0 WHERE reserved!=0", [])?;
        }
        Ok(())
    }

    /// Tokens spent today (reservations included), every lane. Not Apple Intelligence's: they are free,
    /// and would use up the limit meant for a provider that is paid.
    pub fn ai_tokens_today(&self, now_ms: i64) -> Result<u64> {
        if !self.has_table("triage_usage")? {
            return Ok(0);
        }
        let n: i64 = self.db.prepare_cached("SELECT coalesce(sum(tokens_in+tokens_out+reserved),0) FROM triage_usage WHERE day=?1 AND provider<>'apple_intelligence'")?.query_row([usage_day(now_ms)], |r| r.get(0))?;
        Ok(n.max(0) as u64)
    }

    // ----- ai_provider_config -----

    /// The AI settings kept here (defaults when none were kept).
    pub fn ai_config(&self) -> Result<StoredAiConfig> {
        if !self.has_table("ai_provider_config")? {
            return Ok(StoredAiConfig::default());
        }
        let json: Option<String> = self.db.prepare_cached("SELECT config_json FROM ai_provider_config WHERE id=?1")?.query_row([AI_CONFIG_ROW_ID], |r| r.get(0)).optional()?;
        let mut c = json.and_then(|j| serde_json::from_str::<StoredAiConfig>(&j).ok()).unwrap_or_default().from_kept();
        c.replace_retired_defaults();
        Ok(c)
    }

    /// Keep the AI settings.
    pub fn put_ai_config(&mut self, config: &StoredAiConfig, now_ms: i64) -> Result<()> {
        let json = serde_json::to_string(&config.as_kept()).map_err(|_| Error::Invalid("ai config"))?;
        self.db.execute("INSERT INTO ai_provider_config(id,config_json,updated_ms) VALUES(?1,?2,?3) ON CONFLICT(id) DO UPDATE SET config_json=excluded.config_json,updated_ms=excluded.updated_ms", params![AI_CONFIG_ROW_ID, json, now_ms])?;
        Ok(())
    }

    /// The AI settings with a patch applied, kept. Answers the new settings.
    pub fn patch_ai_config(&mut self, patch: &AiConfigPatch, now_ms: i64) -> Result<StoredAiConfig> {
        let mut c = self.ai_config()?;
        c.apply(patch);
        c.replace_retired_defaults();
        self.put_ai_config(&c, now_ms)?;
        Ok(c)
    }

    /// Record where a provider's key is (its keychain handle, or none) and its source.
    pub fn set_ai_key_source(&mut self, provider: AiProviderId, handle: Option<String>, source: KeySource, now_ms: i64) -> Result<StoredAiConfig> {
        let mut c = self.ai_config()?;
        if source == KeySource::None && handle.is_none() {
            c.keys.remove(provider.slug());
        } else {
            c.keys.insert(provider.slug().to_owned(), StoredKey { handle, source });
        }
        self.put_ai_config(&c, now_ms)?;
        Ok(c)
    }

    // ----- ai_thread_held -----

    /// Hold a conversation where the list shows it now (it is hovered or focused) until
    /// `until_ms`: decisions committed meanwhile don't move it. Answers whether it was held.
    pub fn hold_triage_placement(&mut self, a: &str, c: &str, until_ms: i64) -> Result<bool> {
        let Some(p) = self.placement(a, c)? else { return Ok(false) };
        self.db.execute(
            "INSERT INTO ai_thread_held(a,conversation,dest,until_ms) VALUES(?1,?2,?3,?4) ON CONFLICT(a,conversation) DO UPDATE SET until_ms=max(until_ms,excluded.until_ms)",
            params![a, c, p.dest(), until_ms],
        )?;
        Ok(true)
    }

    /// Release holds that ended by `now_ms` (or every hold with `i64::MAX`), republishing those
    /// conversations. Answers the released keys.
    pub fn release_triage_holds(&mut self, now_ms: i64) -> Result<Vec<(String, String)>> {
        self.release_holds("until_ms<=?1", params![now_ms])
    }

    /// Release an account's holds on conversations no longer on screen (`seen`: those that are),
    /// republishing them. Answers the released keys.
    pub fn release_unseen_holds(&mut self, a: &str, seen: &[String]) -> Result<Vec<(String, String)>> {
        let seen = serde_json::to_string(seen).map_err(|_| Error::Invalid("conversations on screen"))?;
        self.release_holds("a=?1 AND conversation NOT IN (SELECT value FROM json_each(?2))", params![a, seen])
    }

    fn release_holds(&mut self, which: &str, with: &[&dyn rusqlite::ToSql]) -> Result<Vec<(String, String)>> {
        if !self.has_table("ai_thread_held")? {
            return Ok(vec![]);
        }
        let tx = self.db.transaction()?;
        let keys: Vec<(String, String)> = {
            let mut st = tx.prepare(&format!("DELETE FROM ai_thread_held WHERE {which} RETURNING a,conversation"))?;
            st.query_map(with, |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?
        };
        if self.indexed && !keys.is_empty() {
            for (a, c) in &keys {
                tx.execute("INSERT OR IGNORE INTO projection_dirty(a,id) VALUES(?1,?2)", params![a, c])?;
            }
            Self::publish(&tx, false)?;
        }
        tx.commit()?;
        Ok(keys)
    }

    // ----- triage_queue -----

    /// Queue conversations (coalesced: a queued one keeps its place, at the better priority).
    /// A `"forced"` reason upgrades in place even at equal priority and resets backoff/attempts;
    /// the person's other asks (`"catchup"`, `"asked"`) take over a background reason, so a row that
    /// was already queued for being on screen still counts as asked for.
    pub fn enqueue_triage(&mut self, keys: &[(String, String)], priority: i64, reason: &str, now_ms: i64) -> Result<usize> {
        let tx = self.db.transaction()?;
        let mut n = 0;
        for (a, c) in keys {
            n += tx.execute(
                "INSERT INTO triage_queue(a,conversation,priority,reason,enqueued_ms) VALUES(?1,?2,?3,?4,?5)
                 ON CONFLICT(a,conversation) DO UPDATE SET
                   priority=min(priority,excluded.priority),
                   reason=CASE WHEN excluded.reason='forced' OR excluded.priority<priority OR (excluded.reason IN ('catchup','asked') AND reason<>'forced') THEN excluded.reason ELSE reason END,
                   not_before_ms=CASE WHEN excluded.reason='forced' THEN 0 ELSE not_before_ms END,
                   attempts=CASE WHEN excluded.reason='forced' THEN 0 ELSE attempts END",
                params![a, c, priority, reason, now_ms],
            )?;
        }
        tx.commit()?;
        Ok(n)
    }

    /// The next conversations to triage, best first, due by `now_ms`.
    pub fn next_triage_batch(&self, limit: usize, now_ms: i64) -> Result<Vec<QueuedTriage>> {
        if !self.has_table("triage_queue")? {
            return Ok(vec![]);
        }
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        Ok(self
            .db
            .prepare_cached("SELECT a,conversation,priority,reason,attempts,enqueued_ms FROM triage_queue WHERE not_before_ms<=?1 ORDER BY priority,enqueued_ms,a,conversation LIMIT ?2")?
            .query_map(params![now_ms, limit], |r| Ok(QueuedTriage { account: r.get(0)?, conversation: r.get(1)?, priority: r.get(2)?, reason: r.get(3)?, attempts: r.get(4)?, enqueued_ms: r.get(5)? }))?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// Done with queued conversations (decided, or given up).
    pub fn dequeue_triage(&mut self, keys: &[(String, String)]) -> Result<()> {
        let tx = self.db.transaction()?;
        for (a, c) in keys {
            tx.execute("DELETE FROM triage_queue WHERE a=?1 AND conversation=?2", params![a, c])?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Everything queued is due now, whatever it was waiting for.
    pub fn make_triage_due(&mut self, now_ms: i64) -> Result<usize> {
        if !self.has_table("triage_queue")? {
            return Ok(0);
        }
        Ok(self.db.execute("UPDATE triage_queue SET not_before_ms=?1 WHERE not_before_ms>?1", params![now_ms])?)
    }

    /// Try a queued conversation again later (`not_before_ms`), counting the attempt.
    pub fn defer_triage(&mut self, a: &str, c: &str, not_before_ms: i64) -> Result<()> {
        self.db.execute("UPDATE triage_queue SET attempts=attempts+1,not_before_ms=?3 WHERE a=?1 AND conversation=?2", params![a, c, not_before_ms])?;
        Ok(())
    }

    /// The conversations a Home tab holds, as the list has them.
    pub fn home_members(&self, section: HomeSection) -> Result<BTreeSet<(String, String)>> {
        if !self.has_table("scope_slot")? {
            return Ok(BTreeSet::new());
        }
        Ok(self.db.prepare_cached("SELECT a,id FROM scope_slot WHERE scope=?1 AND kind=?2")?.query_map(params![HOME_SCOPE, section.slug()], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?)
    }

    /// Triage's counts for `TriageStatus`: (queued, decided).
    pub fn triage_counts(&self) -> Result<(u64, u64)> {
        if !self.has_table("thread_triage")? {
            return Ok((0, 0));
        }
        let (q, d): (i64, i64) = self.db.prepare_cached("SELECT (SELECT count(*) FROM triage_queue),(SELECT count(*) FROM thread_triage WHERE state IN ('ready','seeded'))")?.query_row([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok((q.max(0) as u64, d.max(0) as u64))
    }

    fn inbox_convs_cte(&self) -> Result<&'static str> {
        if self.has_table("scope_slot")? {
            Ok(INBOX_CONVS_SLOT_CTE)
        } else {
            Ok(INBOX_CONVS_FALLBACK_CTE)
        }
    }

    /// (One with nothing but drafts and what was put away isn't sorted by itself, so it isn't counted or
    /// waited for either.)
    fn live_convs_cte(&self) -> Result<String> {
        if self.has_table("scope_slot")? { self.but_drafts(LIVE_CONVS_SLOT_CTE) } else { Ok(LIVE_CONVS_FALLBACK_CTE.to_owned()) }
    }

    /// `cte` without the conversations that have no mail left but drafts and what was put away. Each is
    /// asked for one message: with 100,000 emails, looking for the few marked ones first took 150 ms more.
    fn but_drafts(&self, cte: &str) -> Result<String> {
        Ok(format!(
            "{}      AND {}
)",
            cte.trim_end_matches(')'),
            crate::projection::mail_is_here(&self.db, "s.a", "s.id")?
        ))
    }

    /// `live_convs_cte` for a question whose cutoffs are `?2` and `?3`.
    fn live_convs_since_cte(&self) -> Result<String> {
        if self.has_table("scope_slot")? { self.but_drafts(LIVE_CONVS_SINCE_SLOT_CTE) } else { Ok(LIVE_CONVS_FALLBACK_CTE.to_owned()) }
    }

    /// Live conversation counts (total and untriaged) across all four catch-up scopes,
    /// excluding disabled accounts. Guaranteed monotonic:
    /// `active_14d <= last_30d <= last_90d <= everything`.
    pub fn triage_scope_counts(&self, disabled_accounts: &BTreeSet<String>, now_ms: i64) -> Result<TriageScopeCounts> {
        let cte = self.live_convs_cte()?;
        let disabled_json = serde_json::to_string(disabled_accounts).map_err(|_| Error::Invalid("disabled accounts"))?;
        let cutoff_14d = now_ms.saturating_sub(14 * DAY_MS);
        let cutoff_30d = now_ms.saturating_sub(ACTIVE_INBOX_DAYS * DAY_MS);
        let cutoff_90d = now_ms.saturating_sub(90 * DAY_MS);

        if !self.has_table("thread_triage")? {
            let sql = format!(
                "{cte}
                 SELECT
                   coalesce(sum(CASE WHEN (in_inbox = 1 AND sort_ms >= ?3) OR sort_ms >= ?2 THEN 1 ELSE 0 END), 0),
                   coalesce(sum(CASE WHEN sort_ms >= ?3 THEN 1 ELSE 0 END), 0),
                   coalesce(sum(CASE WHEN sort_ms >= ?4 THEN 1 ELSE 0 END), 0),
                   count(*)
                 FROM live_convs"
            );
            let (a14, l30, l90, all): (i64, i64, i64, i64) = self
                .db
                .prepare_cached(&sql)?
                .query_row(params![disabled_json, cutoff_14d, cutoff_30d, cutoff_90d], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
                })?;
            let (a14, l30, l90, all) = (a14.max(0) as u64, l30.max(0) as u64, l90.max(0) as u64, all.max(0) as u64);
            return Ok(TriageScopeCounts {
                active_14d: a14,
                last_30d: l30,
                last_90d: l90,
                everything: all,
                active_14d_untriaged: a14,
                last_30d_untriaged: l30,
                last_90d_untriaged: l90,
                everything_untriaged: all,
            });
        }

        let sql = format!(
            "{cte}
             SELECT
               coalesce(sum(CASE WHEN (lc.in_inbox = 1 AND lc.sort_ms >= ?3) OR lc.sort_ms >= ?2 THEN 1 ELSE 0 END), 0),
               coalesce(sum(CASE WHEN lc.sort_ms >= ?3 THEN 1 ELSE 0 END), 0),
               coalesce(sum(CASE WHEN lc.sort_ms >= ?4 THEN 1 ELSE 0 END), 0),
               count(*),
               coalesce(sum(CASE WHEN ((lc.in_inbox = 1 AND lc.sort_ms >= ?3) OR lc.sort_ms >= ?2) AND (t.conversation IS NULL OR t.state NOT IN ('ready','seeded','done')) THEN 1 ELSE 0 END), 0),
               coalesce(sum(CASE WHEN lc.sort_ms >= ?3 AND (t.conversation IS NULL OR t.state NOT IN ('ready','seeded','done')) THEN 1 ELSE 0 END), 0),
               coalesce(sum(CASE WHEN lc.sort_ms >= ?4 AND (t.conversation IS NULL OR t.state NOT IN ('ready','seeded','done')) THEN 1 ELSE 0 END), 0),
               coalesce(sum(CASE WHEN t.conversation IS NULL OR t.state NOT IN ('ready','seeded','done') THEN 1 ELSE 0 END), 0)
             FROM live_convs lc
             LEFT JOIN thread_triage t ON (t.a, t.conversation) = (lc.a, lc.id)"
        );
        let row: (i64, i64, i64, i64, i64, i64, i64, i64) = self
            .db
            .prepare_cached(&sql)?
            .query_row(params![disabled_json, cutoff_14d, cutoff_30d, cutoff_90d], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?))
            })?;
        Ok(TriageScopeCounts {
            active_14d: row.0.max(0) as u64,
            last_30d: row.1.max(0) as u64,
            last_90d: row.2.max(0) as u64,
            everything: row.3.max(0) as u64,
            active_14d_untriaged: row.4.max(0) as u64,
            last_30d_untriaged: row.5.max(0) as u64,
            last_90d_untriaged: row.6.max(0) as u64,
            everything_untriaged: row.7.max(0) as u64,
        })
    }

    fn triage_coverage_sql(&self) -> Result<String> {
        let cte = self.live_convs_since_cte()?;
        let scope_where = "((?4 = 1 AND lc.in_inbox = 1 AND lc.sort_ms >= ?3) OR lc.sort_ms >= ?2)";
        if !self.has_table("thread_triage")? {
            return Ok(format!("{cte} SELECT count(*) FROM live_convs lc WHERE {scope_where}"));
        }
        Ok(format!(
            "{cte}
             SELECT
               count(*),
               coalesce(sum(CASE WHEN t.state IN ('ready','seeded','done') THEN 1 ELSE 0 END), 0),
               coalesce(sum(CASE WHEN t.state IN ('failed','error') THEN 1 ELSE 0 END), 0)
             FROM live_convs lc
             LEFT JOIN thread_triage t ON (t.a, t.conversation) = (lc.a, lc.id)
             WHERE {scope_where}"
        ))
    }

    /// `triage_coverage_for` where the four scopes were counted already: only what those don't say is
    /// looked up, by its state.
    pub fn triage_coverage_from(&self, counts: &TriageScopeCounts, disabled_accounts: &BTreeSet<String>, scope: TriageCatchupScope, now_ms: i64) -> Result<TriageCoverage> {
        let (total, untriaged) = (counts.total_for(scope), counts.untriaged_for(scope));
        let mut out = TriageCoverage { total, triaged: total.saturating_sub(untriaged), untriaged, failed: 0, pending: self.triage_counts()?.0 };
        if self.has_table("thread_triage")? {
            let sql = format!(
                "{} SELECT count(*) FROM thread_triage t CROSS JOIN live_convs lc ON (lc.a, lc.id) = (t.a, t.conversation)
                 WHERE t.state IN ('failed','error') AND ((?4 = 1 AND lc.in_inbox = 1 AND lc.sort_ms >= ?3) OR lc.sort_ms >= ?2)",
                self.live_convs_since_cte()?
            );
            let disabled_json = serde_json::to_string(disabled_accounts).map_err(|_| Error::Invalid("disabled accounts"))?;
            let (active, from) = (now_ms.saturating_sub(ACTIVE_INBOX_DAYS * DAY_MS), scope.days().map_or(i64::MIN, |d| now_ms.saturating_sub(d * DAY_MS)));
            let failed: i64 = self.db.prepare_cached(&sql)?.query_row(params![disabled_json, from, active, i64::from(scope == TriageCatchupScope::ActiveAnd14Days)], |r| r.get(0))?;
            out.failed = failed.max(0) as u64;
        }
        Ok(out)
    }

    /// Triage coverage for a specific catch-up scope, excluding `disabled_accounts`.
    pub fn triage_coverage_for(
        &self,
        disabled_accounts: &BTreeSet<String>,
        scope: TriageCatchupScope,
        now_ms: i64,
    ) -> Result<TriageCoverage> {
        let sql = self.triage_coverage_sql()?;
        let disabled_json = serde_json::to_string(disabled_accounts).map_err(|_| Error::Invalid("disabled accounts"))?;
        let active_cutoff = now_ms.saturating_sub(ACTIVE_INBOX_DAYS * DAY_MS);
        let scope_cutoff = scope.days().map_or(i64::MIN, |d| now_ms.saturating_sub(d * DAY_MS));
        let include_active = i64::from(matches!(scope, TriageCatchupScope::ActiveAnd14Days));
        if !self.has_table("thread_triage")? {
            let total: i64 = self
                .db
                .prepare_cached(&sql)?
                .query_row(params![disabled_json, scope_cutoff, active_cutoff, include_active], |r| r.get(0))?;
            let total = total.max(0) as u64;
            return Ok(TriageCoverage { total, triaged: 0, untriaged: total, failed: 0, pending: 0 });
        }
        let (total, triaged, failed): (i64, i64, i64) = self
            .db
            .prepare_cached(&sql)?
            .query_row(params![disabled_json, scope_cutoff, active_cutoff, include_active], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })?;
        let pending: i64 = if self.has_table("triage_queue")? {
            self.db
                .prepare_cached("SELECT count(*) FROM triage_queue WHERE a NOT IN (SELECT value FROM json_each(?1))")?
                .query_row([&disabled_json], |r| r.get(0))?
        } else {
            0
        };
        let total = total.max(0) as u64;
        let triaged = triaged.max(0) as u64;
        let failed = failed.max(0) as u64;
        let pending = pending.max(0) as u64;
        Ok(TriageCoverage { total, triaged, untriaged: total.saturating_sub(triaged), failed, pending })
    }

    fn inbox_triage_targets_sql(&self, mode: TriageRunMode) -> Result<String> {
        let cte = self.live_convs_since_cte()?;
        let scope_where = "((?4 = 1 AND lc.in_inbox = 1 AND lc.sort_ms >= ?3) OR lc.sort_ms >= ?2)";
        Ok(match mode {
            TriageRunMode::RetriageAll => format!(
                "{cte}
                 SELECT lc.a, lc.id
                 FROM live_convs lc
                 WHERE {scope_where}
                 ORDER BY lc.sort_ms DESC, lc.a, lc.id
                 LIMIT ?5"
            ),
            TriageRunMode::CatchUp if self.has_table("thread_triage")? => format!(
                "{cte}
                 SELECT lc.a, lc.id
                 FROM live_convs lc
                 LEFT JOIN thread_triage t ON (t.a, t.conversation) = (lc.a, lc.id)
                 WHERE {scope_where}
                   AND (t.conversation IS NULL OR t.state NOT IN ('ready','seeded','done'))
                 ORDER BY lc.sort_ms DESC, lc.a, lc.id
                 LIMIT ?5"
            ),
            TriageRunMode::CatchUp => format!(
                "{cte}
                 SELECT lc.a, lc.id
                 FROM live_convs lc
                 WHERE {scope_where}
                 ORDER BY lc.sort_ms DESC, lc.a, lc.id
                 LIMIT ?5"
            ),
        })
    }

    /// Scoped conversations eligible for a triage run, newest first, excluding `disabled_accounts`.
    pub fn inbox_triage_targets_scoped(
        &self,
        mode: TriageRunMode,
        scope: TriageCatchupScope,
        disabled_accounts: &BTreeSet<String>,
        now_ms: i64,
        limit: Option<usize>,
    ) -> Result<Vec<(String, String)>> {
        if limit == Some(0) {
            return Ok(vec![]);
        }
        let disabled_json = serde_json::to_string(disabled_accounts).map_err(|_| Error::Invalid("disabled accounts"))?;
        let active_cutoff = now_ms.saturating_sub(ACTIVE_INBOX_DAYS * DAY_MS);
        let scope_cutoff = scope.days().map_or(i64::MIN, |d| now_ms.saturating_sub(d * DAY_MS));
        let include_active = i64::from(matches!(scope, TriageCatchupScope::ActiveAnd14Days));
        let limit_sql = limit.map_or(-1_i64, |n| i64::try_from(n).unwrap_or(i64::MAX));
        let sql = self.inbox_triage_targets_sql(mode)?;
        let mut st = self.db.prepare_cached(&sql)?;
        Ok(st
            .query_map(params![disabled_json, scope_cutoff, active_cutoff, include_active, limit_sql], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// Conversations this device sorted by rules older than `rules`, newest first, as far back as a
    /// catch-up reaches. They keep their place until they are sorted again. What a model or the
    /// person decided isn't among them, nor mail suspected of prompt injection.
    pub fn outdated_triage_targets(&self, rules: u32, scope: TriageCatchupScope, disabled_accounts: &BTreeSet<String>, now_ms: i64, limit: usize) -> Result<Vec<(String, String)>> {
        if limit == 0 || !self.has_table("thread_triage")? {
            return Ok(vec![]);
        }
        let cte = self.live_convs_since_cte()?;
        let disabled_json = serde_json::to_string(disabled_accounts).map_err(|_| Error::Invalid("disabled accounts"))?;
        let active_cutoff = now_ms.saturating_sub(ACTIVE_INBOX_DAYS * DAY_MS);
        let scope_cutoff = scope.days().map_or(i64::MIN, |d| now_ms.saturating_sub(d * DAY_MS));
        let include_active = i64::from(matches!(scope, TriageCatchupScope::ActiveAnd14Days));
        let sql = format!(
            "{cte}
             SELECT lc.a, lc.id
             FROM live_convs lc
             JOIN thread_triage t ON (t.a, t.conversation) = (lc.a, lc.id)
             WHERE ((?4 = 1 AND lc.in_inbox = 1 AND lc.sort_ms >= ?3) OR lc.sort_ms >= ?2)
               AND t.prompt_version < ?6 AND t.model IS NULL AND t.prompt_injection = 0
               AND t.state IN ('ready','seeded') AND t.decided_by IN ('facts','heuristic','kind_memory')
             ORDER BY lc.sort_ms DESC, lc.a, lc.id
             LIMIT ?5"
        );
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        Ok(self
            .db
            .prepare_cached(&sql)?
            .query_map(params![disabled_json, scope_cutoff, active_cutoff, include_active, limit, rules], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// Triage coverage across all visible inbox conversations (`@inboxes`).
    pub fn triage_coverage(&self) -> Result<TriageCoverage> {
        let cte = self.inbox_convs_cte()?;
        if !self.has_table("thread_triage")? {
            let total: i64 = self.db.prepare_cached(&format!("{cte} SELECT count(*) FROM inbox_convs"))?.query_row([], |r| r.get(0))?;
            let total = total.max(0) as u64;
            return Ok(TriageCoverage { total, triaged: 0, untriaged: total, failed: 0, pending: 0 });
        }
        let sql = format!(
            "{cte}
             SELECT
               count(*),
               coalesce(sum(CASE WHEN t.state IN ('ready','seeded','done') THEN 1 ELSE 0 END), 0),
               coalesce(sum(CASE WHEN t.state IN ('failed','error') THEN 1 ELSE 0 END), 0)
             FROM inbox_convs ic
             LEFT JOIN thread_triage t ON (t.a, t.conversation) = (ic.a, ic.id)"
        );
        let (total, triaged, failed): (i64, i64, i64) = self.db.prepare_cached(&sql)?.query_row([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        let pending: i64 = if self.has_table("triage_queue")? {
            self.db.prepare_cached("SELECT count(*) FROM triage_queue")?.query_row([], |r| r.get(0))?
        } else {
            0
        };
        let total = total.max(0) as u64;
        let triaged = triaged.max(0) as u64;
        let failed = failed.max(0) as u64;
        let pending = pending.max(0) as u64;
        Ok(TriageCoverage { total, triaged, untriaged: total.saturating_sub(triaged), failed, pending })
    }

    /// Visible inbox conversations eligible for a triage run, newest first.
    /// - `CatchUp`: conversations with no `thread_triage` row or non-ready state (`pending`, `stale`, `failed`/`error`).
    /// - `RetriageAll`: all visible inbox conversations.
    pub fn inbox_triage_targets(&self, mode: TriageRunMode, limit: Option<usize>) -> Result<Vec<(String, String)>> {
        if limit == Some(0) {
            return Ok(vec![]);
        }
        let cte = self.inbox_convs_cte()?;
        let limit_sql = limit.map_or(-1_i64, |n| i64::try_from(n).unwrap_or(i64::MAX));
        let sql = match mode {
            TriageRunMode::RetriageAll => format!(
                "{cte}
                 SELECT ic.a, ic.id
                 FROM inbox_convs ic
                 ORDER BY ic.sort_ms DESC, ic.a, ic.id
                 LIMIT ?1"
            ),
            TriageRunMode::CatchUp if self.has_table("thread_triage")? => format!(
                "{cte}
                 SELECT ic.a, ic.id
                 FROM inbox_convs ic
                 LEFT JOIN thread_triage t ON (t.a, t.conversation) = (ic.a, ic.id)
                 WHERE t.conversation IS NULL OR t.state NOT IN ('ready','seeded','done')
                 ORDER BY ic.sort_ms DESC, ic.a, ic.id
                 LIMIT ?1"
            ),
            TriageRunMode::CatchUp => format!(
                "{cte}
                 SELECT ic.a, ic.id
                 FROM inbox_convs ic
                 ORDER BY ic.sort_ms DESC, ic.a, ic.id
                 LIMIT ?1"
            ),
        };
        let mut st = self.db.prepare_cached(&sql)?;
        Ok(st.query_map([limit_sql], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?)
    }

    /// Earliest `not_before_ms` among queued triage items (`None` if the queue is empty).
    pub fn next_triage_due_ms(&self) -> Result<Option<i64>> {
        if !self.has_table("triage_queue")? {
            return Ok(None);
        }
        Ok(self.db.prepare_cached("SELECT min(not_before_ms) FROM triage_queue")?.query_row([], |r| r.get::<_, Option<i64>>(0))?)
    }

    /// Number of queued triage items ready to run by `now_ms`.
    pub fn triage_ready_count(&self, now_ms: i64) -> Result<u64> {
        if !self.has_table("triage_queue")? {
            return Ok(0);
        }
        let n: i64 = self.db.prepare_cached("SELECT count(*) FROM triage_queue WHERE not_before_ms<=?1")?.query_row([now_ms], |r| r.get(0))?;
        Ok(n.max(0) as u64)
    }

    /// True when the profile has at least one synthetic demo account and zero real accounts.
    pub fn has_only_synthetic_accounts(&self) -> Result<bool> {
        Ok(self
            .db
            .prepare_cached("SELECT EXISTS(SELECT 1 FROM accounts WHERE kind='synthetic') AND NOT EXISTS(SELECT 1 FROM accounts WHERE kind!='synthetic')")?
            .query_row([], |r| r.get(0))?)
    }

    /// Whether the person switched the AI off for every account they see (the demo's are hidden beside
    /// their own), or has none.
    pub fn ai_off_everywhere(&self) -> Result<bool> {
        let off = self.ai_config()?.disabled_accounts;
        let seen: Vec<String> = self
            .db
            .prepare_cached("SELECT id FROM accounts WHERE kind!='synthetic' OR NOT EXISTS(SELECT 1 FROM accounts WHERE kind!='synthetic')")?
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(seen.iter().all(|a| off.contains(a)))
    }

    /// True when `account` exists and is a synthetic demo account.
    pub fn is_synthetic_account(&self, account: &str) -> Result<bool> {
        Ok(self
            .db
            .prepare_cached("SELECT EXISTS(SELECT 1 FROM accounts WHERE id=?1 AND kind='synthetic')")?
            .query_row([account], |r| r.get(0))?)
    }

    // ----- suggested actions -----

    /// Mark one of a conversation's suggested actions dismissed or executed (wherever it is
    /// offered: row, reader or quick reply). Answers whether one was found.
    pub fn mark_triage_action(&mut self, a: &str, c: &str, action_id: &str, executed: bool, now_ms: i64) -> Result<bool> {
        let tx = self.db.transaction()?;
        let Some(mut rec) = read_record(&tx, a, c)? else { return Ok(false) };
        let mut found = false;
        for list in [&mut rec.row_actions, &mut rec.reader_actions, &mut rec.quick_replies] {
            for act in list.iter_mut().filter(|x| x.id == action_id) {
                if executed && act.kind == ActionKind::PayInvoice {
                    act.opened_ms = Some(now_ms);
                } else if executed {
                    act.executed = true;
                } else {
                    act.dismissed = true;
                }
                found = true;
            }
        }
        if found {
            put_record(&tx, &TriageRecord { decided_from_entry: None, ..rec }, None, now_ms)?;
        }
        tx.commit()?;
        Ok(found)
    }

    // ----- AI chat -----

    /// Start a kept chat. Answers it.
    pub fn create_chat_session(&mut self, id: &str, title: &str, scope: &AiChatScope, now_ms: i64) -> Result<AiChatSession> {
        let scope_json = serde_json::to_string(scope).map_err(|_| Error::Invalid("chat scope"))?;
        self.db.execute("INSERT INTO ai_chat_sessions(id,title,scope_json,created_ms,updated_ms) VALUES(?1,?2,?3,?4,?4)", params![id, title, scope_json, now_ms])?;
        Ok(AiChatSession { id: id.to_owned(), title: title.to_owned(), created_ms: now_ms, updated_ms: now_ms, message_count: 0, scope: scope.clone(), preview: String::new() })
    }

    /// Keep a chat turn (new, or replaced by id as it streams and settles).
    pub fn put_chat_message(&mut self, m: &AiChatMessage) -> Result<()> {
        let tx = self.db.transaction()?;
        let scope = serde_json::to_string(&m.scope).map_err(|_| Error::Invalid("chat scope"))?;
        let cites = serde_json::to_string(&m.citations).map_err(|_| Error::Invalid("citations"))?;
        let props = serde_json::to_string(&m.proposals).map_err(|_| Error::Invalid("proposals"))?;
        let role = match m.role {
            AiChatRole::User => "user",
            AiChatRole::Assistant => "assistant",
        };
        tx.execute(
            "INSERT INTO ai_chat_messages(id,session_id,seq,role,text,scope_json,citations_json,proposals_json,status,model,created_ms)
             VALUES(?1,?2,(SELECT coalesce(max(seq),0)+1 FROM ai_chat_messages WHERE session_id=?2),?3,?4,?5,?6,?7,?8,?9,?10)
             ON CONFLICT(id) DO UPDATE SET text=excluded.text,citations_json=excluded.citations_json,proposals_json=excluded.proposals_json,status=excluded.status,model=excluded.model",
            params![m.id, m.session_id, role, m.text, scope, cites, props, m.status.slug(), m.model, m.created_ms],
        )?;
        tx.execute("UPDATE ai_chat_sessions SET updated_ms=max(updated_ms,?2) WHERE id=?1", params![m.session_id, m.created_ms])?;
        tx.commit()?;
        Ok(())
    }

    /// Kept chats, the most recent first. Populates `preview` from the latest non-empty assistant
    /// answer (falling back to the latest non-empty turn), flattened to one line and capped to 140
    /// characters.
    pub fn chat_sessions(&self, limit: usize) -> Result<Vec<AiChatSession>> {
        if !self.has_table("ai_chat_sessions")? {
            return Ok(vec![]);
        }
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        let mut st = self.db.prepare_cached(
            "SELECT s.id,s.title,s.scope_json,s.created_ms,s.updated_ms,
                    (SELECT count(*) FROM ai_chat_messages m WHERE m.session_id=s.id),
                    coalesce(
                        (SELECT m.text FROM ai_chat_messages m WHERE m.session_id=s.id AND m.role='assistant' AND trim(m.text)!='' ORDER BY m.seq DESC LIMIT 1),
                        (SELECT m.text FROM ai_chat_messages m WHERE m.session_id=s.id AND trim(m.text)!='' ORDER BY m.seq DESC LIMIT 1),
                        ''
                    )
             FROM ai_chat_sessions s ORDER BY s.updated_ms DESC,s.id LIMIT ?1",
        )?;
        Ok(st
            .query_map([limit], |r| {
                let raw_preview: String = r.get(6)?;
                Ok(AiChatSession {
                    id: r.get(0)?,
                    title: r.get(1)?,
                    scope: serde_json::from_str(&r.get::<_, String>(2)?).unwrap_or_default(),
                    created_ms: r.get(3)?,
                    updated_ms: r.get(4)?,
                    message_count: u32::try_from(r.get::<_, i64>(5)?.max(0)).unwrap_or(u32::MAX),
                    preview: format_chat_preview(&raw_preview),
                })
            })?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// Alias for `chat_sessions` for readability.
    pub fn list_chat_sessions(&self, limit: usize) -> Result<Vec<AiChatSession>> {
        self.chat_sessions(limit)
    }

    /// Persisted `Last searched` threads, newest first (at most `limit`).
    pub fn list_recent_searches(&self, limit: usize) -> Result<Vec<RecentSearchItem>> {
        if limit == 0 || !self.has_table("ai_provider_config")? {
            return Ok(vec![]);
        }
        let json: Option<String> = self
            .db
            .prepare_cached("SELECT config_json FROM ai_provider_config WHERE id=?1")?
            .query_row([RECENT_SEARCHES_ROW_ID], |r| r.get(0))
            .optional()?;
        let mut items: Vec<RecentSearchItem> = json.and_then(|j| serde_json::from_str(&j).ok()).unwrap_or_default();
        items.sort_by_key(|a| std::cmp::Reverse(a.touched_ms));
        items.truncate(limit);
        Ok(items)
    }

    /// Record a searched/opened thread in persisted `Last searched` history. Deduplicates by
    /// `thread_key` and keeps the newest 12 entries.
    pub fn record_recent_search(&mut self, item: &RecentSearchItem) -> Result<()> {
        if !self.has_table("ai_provider_config")? {
            return Ok(());
        }
        let tx = self.db.transaction()?;
        let existing: Option<String> = tx
            .query_row(
                "SELECT config_json FROM ai_provider_config WHERE id=?1",
                [RECENT_SEARCHES_ROW_ID],
                |r| r.get(0),
            )
            .optional()?;
        let mut items: Vec<RecentSearchItem> = existing.and_then(|j| serde_json::from_str(&j).ok()).unwrap_or_default();
        items.retain(|x| x.thread_key != item.thread_key);
        items.push(item.clone());
        items.sort_by_key(|a| std::cmp::Reverse(a.touched_ms));
        items.truncate(RECENT_SEARCHES_LIMIT);
        let json = serde_json::to_string(&items).map_err(|_| Error::Invalid("recent searches"))?;
        tx.execute(
            "INSERT INTO ai_provider_config(id,config_json,updated_ms) VALUES(?1,?2,?3)
             ON CONFLICT(id) DO UPDATE SET config_json=excluded.config_json,updated_ms=excluded.updated_ms",
            params![RECENT_SEARCHES_ROW_ID, json, item.touched_ms],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// One chat's turns, oldest first. A turn left streaming by a stop reads as cancelled.
    pub fn chat_messages(&self, session_id: &str) -> Result<Vec<AiChatMessage>> {
        if !self.has_table("ai_chat_messages")? {
            return Ok(vec![]);
        }
        let upto: i64 = self.db.prepare_cached(&format!("SELECT coalesce(max(CAST(substr(name,{}) AS INTEGER)),0) FROM draft_migration WHERE name LIKE '{OLD_ANSWERS}%'", OLD_ANSWERS.len() + 1))?.query_row([], |r| r.get(0))?;
        let mut st = self.db.prepare_cached("SELECT id,session_id,role,text,scope_json,citations_json,proposals_json,status,model,created_ms,role='assistant' AND created_ms<=?2 FROM ai_chat_messages WHERE session_id=?1 ORDER BY seq")?;
        Ok(st
            .query_map(params![session_id, upto], |r| {
                Ok(AiChatMessage {
                    id: r.get(0)?,
                    session_id: r.get(1)?,
                    role: if r.get::<_, String>(2)? == "assistant" { AiChatRole::Assistant } else { AiChatRole::User },
                    text: r.get(3)?,
                    scope: serde_json::from_str(&r.get::<_, String>(4)?).unwrap_or_default(),
                    citations: serde_json::from_str(&r.get::<_, String>(5)?).unwrap_or_default(),
                    proposals: serde_json::from_str(&r.get::<_, String>(6)?).unwrap_or_default(),
                    status: AiChatMessageStatus::from_slug(&r.get::<_, String>(7)?),
                    model: r.get(8)?,
                    created_ms: r.get(9)?,
                    stays_here: r.get(10)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// `chat_messages` for an AI that is asked again in the same chat: without the words of the answers an
    /// earlier build wrote, which may quote a draft it read as mail. What the person wrote always goes.
    pub fn chat_messages_to_send(&self, session_id: &str) -> Result<Vec<AiChatMessage>> {
        let mut said = self.chat_messages(session_id)?;
        said.iter_mut().filter(|m| m.stays_here).for_each(AiChatMessage::left_out);
        Ok(said)
    }

    /// Turns left streaming when the engine last stopped: settled as cancelled. Answers how many.
    pub fn settle_stale_chat_messages(&mut self) -> Result<usize> {
        Ok(self.db.execute("UPDATE ai_chat_messages SET status='cancelled' WHERE status='streaming'", [])?)
    }

    /// Forget a chat and its turns. Answers whether there was one.
    pub fn delete_chat_session(&mut self, session_id: &str) -> Result<bool> {
        Ok(self.db.execute("DELETE FROM ai_chat_sessions WHERE id=?1", [session_id])? > 0)
    }

    // ----- triage_fts -----

    /// Conversations whose triage words match (summaries, facts, why), best first: (account,
    /// conversation, bm25 rank; lower is better). `query` is plain words; each is matched as a
    /// prefix. Empty for words with nothing to match.
    pub fn triage_search(&self, query: &str, limit: usize) -> Result<Vec<(String, String, f64)>> {
        self.triage_found(query, limit, "")
    }

    /// The same among what a search looks through: accounts that are shown, and nothing in Spam or Trash.
    pub fn triage_search_live(&self, query: &str, limit: usize) -> Result<Vec<(String, String, f64)>> {
        self.triage_found(query, limit, " AND t.a IN(SELECT id FROM accounts WHERE kind!='synthetic' OR NOT EXISTS(SELECT 1 FROM accounts WHERE kind!='synthetic')) AND EXISTS(SELECT 1 FROM scope_slot x WHERE (x.scope,x.a,x.id)=('@live',t.a,t.conversation))")
    }

    fn triage_found(&self, query: &str, limit: usize, among: &str) -> Result<Vec<(String, String, f64)>> {
        if !self.has_table("thread_triage")? {
            return Ok(vec![]);
        }
        let words: Vec<String> = query.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).take(12).map(|w| format!("\"{w}\"*")).collect();
        if words.is_empty() {
            return Ok(vec![]);
        }
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        let mut st = self.db.prepare_cached(&format!("SELECT t.a,t.conversation,bm25(triage_fts) r FROM triage_fts f CROSS JOIN thread_triage t ON t.rowid=f.rowid WHERE triage_fts MATCH ?1 AND t.prompt_injection=0{among} ORDER BY r LIMIT ?2"))?;
        Ok(st.query_map(params![words.join(" "), limit], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<rusqlite::Result<_>>()?)
    }

    // ----- projection -----

    /// One list scope's conversations and unread, as its tallies count them (the sidebar's
    /// badges for `@home` and the bucket scopes; any scope works).
    pub fn aplos_scope_count(&self, scope: &str, now_ms: i64) -> Result<inbox_api::Count> {
        let sc = self.list_scope(scope, now_ms)?;
        let mut out = inbox_api::Count::default();
        for b in self.bins(sc)? {
            out.total += b.count.total;
            out.unread += b.count.unread;
        }
        Ok(out)
    }
}

/// Where the projection lists a conversation: a Home section or a bucket.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Placement {
    bucket: SidebarBucket,
    section: Option<HomeSection>,
}

impl Placement {
    fn of(scope: &str, kind: &str) -> Option<Self> {
        if scope == HOME_SCOPE {
            return HomeSection::from_slug(kind).map(|s| Self { bucket: SidebarBucket::Home, section: Some(s) });
        }
        SidebarBucket::from_scope(scope).map(|bucket| Self { bucket, section: None })
    }
    /// Its destination as the projection writes it (`ai_thread_held.dest`).
    fn dest(self) -> &'static str {
        match (self.bucket, self.section) {
            (SidebarBucket::Home, Some(s)) => s.slug(),
            (SidebarBucket::Home, None) => HomeSection::NeedsYou.slug(),
            (b, _) => b.scope_str(),
        }
    }
}

fn format_chat_preview(raw: &str) -> String {
    let flat = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.is_empty() {
        return String::new();
    }
    if flat.chars().count() <= CHAT_PREVIEW_MAX_CHARS {
        return flat;
    }
    let cut: String = flat.chars().take(CHAT_PREVIEW_MAX_CHARS - 1).collect();
    match cut.rfind(' ') {
        Some(pos) if pos >= 60 => format!("{}…", &cut[..pos]),
        _ => format!("{cut}…"),
    }
}

/// A row as shown: the decision, the person's move over it, the list's actual placement last.
fn effective_row(rec: &TriageRecord, rev: u64, over: Option<&TriageOverride>, place: Option<Placement>) -> ThreadTriageRow {
    let mut row = ThreadTriageRow {
        job: rec.job,
        bucket: rec.bucket,
        section: rec.section,
        treatment: rec.treatment,
        state: rec.state,
        decided_by: rec.decided_by,
        short_summary: rec.short_summary.clone(),
        due_date_ms: rec.due_date_ms,
        due_date_only: rec.due_date_only,
        awaiting_reply: rec.awaiting_reply,
        waiting_overdue: rec.waiting_overdue,
        row_actions: rec.row_actions.clone(),
        quote: rec.quote.clone(),
        why: rec.why.clone(),
        triage_rev: rev,
    };
    if let Some(o) = over {
        if let Some(b) = o.bucket {
            row.bucket = b;
        }
        if o.section.is_some() {
            row.section = o.section;
        }
        if let Some(t) = o.treatment {
            row.treatment = t;
        }
        if o.bucket.is_some() || o.section.is_some() {
            row.decided_by = DecidedBy::User;
        }
    }
    if let Some(p) = place {
        row.bucket = p.bucket;
        row.section = p.section;
    }
    if rec.prompt_injection_suspected {
        row.short_summary = None;
        row.row_actions.clear();
        row.why = None;
        row.quote = None;
    }
    row.normalized()
}

const RECORD_COLUMNS: &str = "t.a,t.conversation,t.job,t.bucket,t.section,t.treatment,t.state,t.decided_by,t.confidence,t.sure,t.short_summary,t.due_date_ms,t.awaiting_reply,t.why,t.prompt_injection,t.model,t.prompt_version,t.row_actions_json,t.detail_json,t.decided_from_entry,t.seen_upto,t.content_hash,t.updated_ms,t.rev,t.due_date_only";

fn record_from_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<TriageRecord> {
    let detail: Detail = r.get::<_, Option<String>>(18)?.and_then(|j| serde_json::from_str(&j).ok()).unwrap_or_default();
    Ok(TriageRecord {
        account: r.get(0)?,
        conversation: r.get(1)?,
        job: AplosJob::from_slug(&r.get::<_, String>(2)?).unwrap_or_default(),
        bucket: SidebarBucket::from_slug(&r.get::<_, String>(3)?).unwrap_or_default(),
        section: r.get::<_, Option<String>>(4)?.as_deref().and_then(HomeSection::from_slug),
        treatment: Treatment::from_slug(&r.get::<_, String>(5)?).unwrap_or_default(),
        state: TriageState::from_slug(&r.get::<_, String>(6)?).unwrap_or_default(),
        decided_by: DecidedBy::from_slug(&r.get::<_, String>(7)?),
        confidence: r.get::<_, f64>(8)? as f32,
        sure: r.get(9)?,
        short_summary: r.get(10)?,
        due_date_ms: r.get(11)?,
        due_date_only: r.get(24)?,
        awaiting_reply: r.get(12)?,
        waiting_overdue: detail.waiting_overdue,
        quote: detail.quote,
        why: r.get(13)?,
        prompt_injection_suspected: r.get(14)?,
        model: r.get(15)?,
        prompt_version: u32::try_from(r.get::<_, i64>(16)?.max(0)).unwrap_or(0),
        row_actions: serde_json::from_str(&r.get::<_, String>(17)?).unwrap_or_default(),
        summary: detail.summary,
        reader_actions: detail.reader_actions,
        quick_replies: detail.quick_replies,
        decided_from_entry: r.get(19)?,
        seen_upto: r.get(20)?,
        old_words: !detail.mail_only,
    })
}

fn read_record(db: &rusqlite::Connection, a: &str, c: &str) -> Result<Option<TriageRecord>> {
    Ok(db.prepare_cached(&format!("SELECT {RECORD_COLUMNS} FROM thread_triage t WHERE t.a=?1 AND t.conversation=?2"))?.query_row(params![a, c], record_from_row).optional()?)
}

/// The person's live move of a conversation, in a transaction.
fn live_override(tx: &Transaction<'_>, key: &inbox_api::Key) -> Result<Option<TriageOverride>> {
    Ok(tx
        .prepare_cached("SELECT bucket,section,treatment,revision,at_ms FROM triage_overrides WHERE a=?1 AND conversation=?2 AND deleted=0")?
        .query_row(params![key.account, key.id], |r| override_from_row(r, 0))
        .optional()?)
}

/// Keeps the person's move of a conversation, or takes it back: a tombstone where nothing is set.
fn put_override(tx: &Transaction<'_>, key: &inbox_api::Key, to: TriagePlace, treatment: Option<Treatment>, now_ms: i64) -> Result<()> {
    let clear = to.bucket.is_none() && treatment.is_none();
    tx.prepare_cached(
        "INSERT INTO triage_overrides(a,conversation,bucket,section,treatment,upto_ms,revision,deleted,at_ms) VALUES(?1,?2,?3,?4,?5,?6,1,?7,?6)
         ON CONFLICT(a,conversation) DO UPDATE SET bucket=excluded.bucket,section=excluded.section,treatment=excluded.treatment,upto_ms=excluded.upto_ms,revision=revision+1,deleted=excluded.deleted,at_ms=excluded.at_ms",
    )?
    .execute(params![key.account, key.id, to.bucket.map(SidebarBucket::slug), to.section.map(HomeSection::slug), treatment.map(Treatment::slug), now_ms, clear])?;
    Ok(())
}

fn override_from_row(r: &rusqlite::Row<'_>, at: usize) -> rusqlite::Result<TriageOverride> {
    Ok(TriageOverride {
        bucket: r.get::<_, Option<String>>(at)?.as_deref().and_then(SidebarBucket::from_slug),
        section: r.get::<_, Option<String>>(at + 1)?.as_deref().and_then(HomeSection::from_slug),
        treatment: r.get::<_, Option<String>>(at + 2)?.as_deref().and_then(Treatment::from_slug),
        revision: r.get(at + 3)?,
        at_ms: r.get(at + 4)?,
    })
}

/// The newest message that was sent or received and is still there, else the newest that was put away.
/// None of the person's own that was put away, which may have been a draft, and so none in a conversation
/// of nothing else (`mail_page_tail`).
fn newest_entry(db: &rusqlite::Connection, a: &str, c: &str) -> Result<Option<String>> {
    let away = crate::projection::put_away(db, "e")?;
    let sql = format!(
        "SELECT e.id FROM entries e WHERE e.a=?1 AND e.conversation=?2 AND NOT {} AND NOT ({away} AND {}) ORDER BY {away},e.date_ms DESC,e.id DESC LIMIT 1",
        crate::projection::unsent(db, "e")?,
        crate::projection::own(db, "e")?
    );
    Ok(db.prepare_cached(&sql)?.query_row(params![a, c], |r| r.get(0)).optional()?)
}

/// Whose mail a conversation is: the last to write in it but the person (`own`: every address of
/// theirs). The sender the sorting
/// rules are looked up by (inbox-engine's `snapshot_thread`), so a rule kept here is found again;
/// kept for whoever began the conversation, one made on a colleague's reply never matched.
fn conversation_sender(db: &rusqlite::Connection, a: &str, c: &str, own: &[String]) -> Result<Option<String>> {
    let own = own.iter().map(|o| o.trim().to_lowercase()).collect::<Vec<_>>();
    Ok(db
        .prepare_cached("SELECT lower(trim(e.endpoint)) FROM entries e WHERE e.a=?1 AND e.conversation=?2 AND e.endpoint IS NOT NULL AND lower(trim(e.endpoint)) NOT IN(SELECT value FROM json_each(?3)) ORDER BY e.date_ms DESC,e.id DESC LIMIT 1")?
        .query_row(params![a, c, crate::submission::json(&own)?], |r| r.get(0))
        .optional()?)
}

fn put_rule(tx: &Transaction<'_>, rule: &SenderRule) -> Result<()> {
    tx.execute(
        "INSERT INTO triage_sender_rules(a,sender,shape,job,bucket,section,treatment,source,hits,revision,deleted,at_ms) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,1,0,?10)
         ON CONFLICT(a,sender,shape) DO UPDATE SET job=excluded.job,bucket=excluded.bucket,section=excluded.section,treatment=excluded.treatment,source=excluded.source,hits=excluded.hits,revision=revision+1,deleted=0,at_ms=excluded.at_ms",
        params![
            rule.account,
            rule.sender.trim().to_lowercase(),
            rule.shape,
            rule.job.map(AplosJob::slug),
            rule.bucket.map(SidebarBucket::slug),
            rule.section.map(HomeSection::slug),
            rule.treatment.map(Treatment::slug),
            rule.source,
            i64::try_from(rule.hits).unwrap_or(i64::MAX),
            rule.at_ms
        ],
    )?;
    Ok(())
}

/// Keep a decision in the caller's transaction (fences, history, index); see `put_thread_triage`.
/// `put_record`, for a decision just made: deciding again doesn't forget that a payment page was opened.
fn decide(tx: &Transaction<'_>, rec: &TriageRecord, expect_rev: Option<u64>, now_ms: i64) -> Result<TriageCommit> {
    let mut rec = std::borrow::Cow::Borrowed(rec);
    if rec.row_actions.iter().chain(&rec.reader_actions).any(|x| x.kind == ActionKind::PayInvoice)
        && let Some(was) = read_record(tx, &rec.account, &rec.conversation)?
    {
        let opened = |id: &str| was.row_actions.iter().chain(&was.reader_actions).find(|x| x.id == id).and_then(|x| x.opened_ms);
        let rec = rec.to_mut();
        for act in rec.row_actions.iter_mut().chain(&mut rec.reader_actions) {
            act.opened_ms = act.opened_ms.or_else(|| opened(&act.id));
        }
    }
    put_record(tx, &rec, expect_rev, now_ms)
}
fn put_record(tx: &Transaction<'_>, rec: &TriageRecord, expect_rev: Option<u64>, now_ms: i64) -> Result<TriageCommit> {
    let (a, c) = (&rec.account, &rec.conversation);
    let current: Option<(i64, String, String)> = tx
        .prepare_cached("SELECT rev,content_hash,state FROM thread_triage WHERE a=?1 AND conversation=?2")?
        .query_row(params![a, c], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .optional()?;
    if let Some(expect) = expect_rev
        && current.as_ref().map_or(0, |(r, _, _)| r.max(&0).unsigned_abs()) != expect
    {
        return Ok(TriageCommit::Stale);
    }
    if let Some(from) = &rec.decided_from_entry
        && newest_entry(tx, a, c)?.is_some_and(|n| &n != from)
    {
        return Ok(TriageCommit::Stale);
    }
    let hash = rec.content_hash();
    if let Some((rev, kept, existing_state)) = &current
        && *kept == hash
    {
        if existing_state != rec.state.slug() {
            tx.execute(
                "UPDATE thread_triage SET state=?3,seen_upto=coalesce(?4,seen_upto),decided_from_entry=coalesce(?5,decided_from_entry),updated_ms=?6 WHERE a=?1 AND conversation=?2",
                params![a, c, rec.state.slug(), rec.seen_upto, rec.decided_from_entry, now_ms],
            )?;
        } else {
            tx.execute(
                "UPDATE thread_triage SET seen_upto=coalesce(?3,seen_upto),decided_from_entry=coalesce(?4,decided_from_entry) WHERE a=?1 AND conversation=?2",
                params![a, c, rec.seen_upto, rec.decided_from_entry],
            )?;
        }
        return Ok(TriageCommit::Unchanged { rev: rev.max(&0).unsigned_abs() });
    }
    let rev: i64 = tx.query_row("SELECT coalesce(max(rev),0)+1 FROM thread_triage", [], |r| r.get(0))?;
    tx.execute(
        "INSERT INTO thread_triage(a,conversation,rev,content_hash,decided_from_entry,seen_upto,job,bucket,section,treatment,state,decided_by,confidence,sure,short_summary,due_date_ms,due_date_only,awaiting_reply,why,prompt_injection,model,prompt_version,row_actions_json,detail_json,updated_ms)
         VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21,?22,?23,?24,?25)
         ON CONFLICT(a,conversation) DO UPDATE SET rev=excluded.rev,content_hash=excluded.content_hash,decided_from_entry=coalesce(excluded.decided_from_entry,decided_from_entry),seen_upto=coalesce(excluded.seen_upto,seen_upto),
           job=excluded.job,bucket=excluded.bucket,section=excluded.section,treatment=excluded.treatment,state=excluded.state,decided_by=excluded.decided_by,confidence=excluded.confidence,sure=excluded.sure,
           short_summary=excluded.short_summary,due_date_ms=excluded.due_date_ms,due_date_only=excluded.due_date_only,awaiting_reply=excluded.awaiting_reply,why=excluded.why,prompt_injection=excluded.prompt_injection,model=excluded.model,
           prompt_version=excluded.prompt_version,row_actions_json=excluded.row_actions_json,detail_json=excluded.detail_json,updated_ms=excluded.updated_ms",
        params![
            a,
            c,
            rev,
            hash,
            rec.decided_from_entry,
            rec.seen_upto,
            rec.job.slug(),
            rec.bucket.slug(),
            rec.section.map(HomeSection::slug),
            rec.treatment.slug(),
            rec.state.slug(),
            rec.decided_by.slug(),
            f64::from(rec.confidence),
            rec.sure,
            rec.short_summary,
            rec.due_date_ms,
            rec.due_date_only,
            rec.awaiting_reply,
            rec.why,
            rec.prompt_injection_suspected,
            rec.model,
            i64::from(rec.prompt_version),
            rec.row_actions_json(),
            rec.detail_json(),
            now_ms
        ],
    )?;
    // History (undo and evals), the last few per conversation.
    let snapshot = serde_json::json!({
        "job": rec.job.slug(), "bucket": rec.bucket.slug(), "section": rec.section.map(HomeSection::slug), "treatment": rec.treatment.slug(),
        "state": rec.state.slug(), "decided_by": rec.decided_by.slug(), "confidence": rec.confidence, "sure": rec.sure,
        "short_summary": rec.short_summary, "model": rec.model, "prompt_version": rec.prompt_version, "decided_from_entry": rec.decided_from_entry,
    });
    tx.execute("INSERT INTO thread_triage_history(a,conversation,rev,at_ms,record_json) VALUES(?1,?2,?3,?4,?5)", params![a, c, rev, now_ms, snapshot.to_string()])?;
    tx.execute(
        "DELETE FROM thread_triage_history WHERE a=?1 AND conversation=?2 AND id NOT IN (SELECT id FROM thread_triage_history WHERE a=?1 AND conversation=?2 ORDER BY id DESC LIMIT ?3)",
        params![a, c, HISTORY_KEEP],
    )?;
    // The summaries' index, by the row's own rowid.
    let rowid: i64 = tx.query_row("SELECT rowid FROM thread_triage WHERE a=?1 AND conversation=?2", params![a, c], |r| r.get(0))?;
    tx.execute("DELETE FROM triage_fts WHERE rowid=?1", [rowid])?;
    let (text, facts) = rec.fts_text();
    if !rec.prompt_injection_suspected && !(text.is_empty() && facts.is_empty()) {
        tx.execute("INSERT INTO triage_fts(rowid,summary,facts) VALUES(?1,?2,?3)", params![rowid, text, facts])?;
    }
    Ok(TriageCommit::Written { rev: rev.max(0).unsigned_abs() })
}

/// The Aplos scopes for the dirty conversations, in `Store::publish`'s transaction, right after
/// their base rows (`@inboxes`, `@live`) are written and before the change feed is read.
pub(crate) fn publish_aplos(tx: &Transaction<'_>) -> Result<()> {
    // Some of conversation `d` was deleted or is spam, and what isn't is only the person's own: in
    // no inbox, archive, folder or label. (`@archive` has a labels account's archived mail.)
    const REMNANT: &str = "EXISTS(SELECT 1 FROM scope_slot g WHERE (g.a,g.id)=(d.a,d.id) AND g.scope IN ('@junk','@trash'))
           AND NOT EXISTS(SELECT 1 FROM scope_slot g LEFT JOIN collections b ON (b.a,b.id)=(g.a,g.scope) WHERE (g.a,g.id)=(d.a,d.id) AND (g.scope IN ('@inboxes','@archive') OR b.role IN ('inbox','archive','custom')))";
    let ready: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='ai_thread_held')", [], |r| r.get(0))?;
    if !ready {
        return Ok(());
    }
    let has_override = tx.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='filing_override')", [], |r| r.get::<_, bool>(0))?;
    let legacy = if has_override {
        format!(
            "(SELECT {} WHERE EXISTS(SELECT 1 FROM filing_override fo WHERE (fo.a,fo.conversation)=(s.a,s.id)) OR EXISTS(SELECT 1 FROM filing f WHERE (f.a,f.id)=(s.a,s.id) AND f.basis LIKE 'you moved this sender%'))",
            fallback_sql("s.kind")
        )
    } else {
        format!("(SELECT {} WHERE EXISTS(SELECT 1 FROM filing f WHERE (f.a,f.id)=(s.a,s.id) AND f.basis LIKE 'you moved this sender%'))", fallback_sql("s.kind"))
    };
    let sql = format!(
        "CREATE TEMP TABLE IF NOT EXISTS aplos_dest(a TEXT,id TEXT,dest TEXT NOT NULL,PRIMARY KEY(a,id)) WITHOUT ROWID;
         DELETE FROM temp.aplos_dest;
         INSERT OR IGNORE INTO temp.aplos_dest SELECT s.a,s.id,coalesce(
           (SELECT coalesce({over_bucket},{over_section}) FROM triage_overrides o WHERE (o.a,o.conversation)=(s.a,s.id) AND o.deleted=0),
           {legacy},
           (SELECT h.dest FROM ai_thread_held h WHERE (h.a,h.conversation)=(s.a,s.id)),
           (SELECT coalesce({ai_bucket},CASE WHEN t.bucket='home' THEN {ai_section} END) FROM thread_triage t WHERE (t.a,t.conversation)=(s.a,s.id) AND t.state IN ('seeded','ready','stale') AND t.prompt_injection=0),
           {fallback})
         FROM scope_slot s WHERE s.scope IN ('@inboxes','@live') AND (s.a,s.id) IN (SELECT a,id FROM projection_dirty);
         INSERT OR IGNORE INTO scope_slot SELECT CASE WHEN d.dest LIKE '@bucket:%' THEN d.dest ELSE '{HOME_SCOPE}' END,s.a,s.id,CASE WHEN d.dest LIKE '@bucket:%' THEN s.kind ELSE d.dest END,s.team,s.invite,s.u,s.f,s.date
           FROM temp.aplos_dest d CROSS JOIN scope_slot s ON (s.scope,s.a,s.id)=('@inboxes',d.a,d.id) WHERE d.dest!='{BUCKET_RECORDS}';
         INSERT OR IGNORE INTO scope_slot SELECT '{BUCKET_RECORDS}',s.a,s.id,s.kind,s.team,s.invite,s.u,s.f,s.date
           FROM temp.aplos_dest d CROSS JOIN scope_slot s ON (s.scope,s.a,s.id)=('@live',d.a,d.id) WHERE d.dest='{BUCKET_RECORDS}' AND NOT ({REMNANT});
         DELETE FROM temp.aplos_dest;",
        over_bucket = bucket_scope_sql("o.bucket"),
        over_section = section_sql("o.section"),
        ai_bucket = bucket_scope_sql("t.bucket"),
        ai_section = section_sql("t.section"),
        fallback = fallback_sql("s.kind"),
    );
    tx.execute_batch(&sql)?;
    Ok(())
}

/// Conversations an older build republished without their Aplos rows (it knows nothing of
/// them), marked for the projection again; also the first fill of a profile from before 28.
pub(crate) fn reconcile_aplos(tx: &Transaction<'_>) -> Result<()> {
    let ready: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='thread_triage')", [], |r| r.get(0))?;
    if !ready {
        return Ok(());
    }
    tx.execute_batch(&format!(
        "INSERT INTO projection_dirty SELECT s.a,s.id FROM scope_slot s WHERE s.scope='@inboxes' AND NOT EXISTS(SELECT 1 FROM scope_slot h WHERE h.a=s.a AND h.id=s.id AND h.scope IN ('{HOME_SCOPE}','{BUCKET_RECORDS}','{BUCKET_NEWSLETTERS}','{BUCKET_EVERYTHING_ELSE}')) ON CONFLICT DO NOTHING;
         INSERT INTO projection_dirty SELECT s.a,s.id FROM scope_slot s WHERE s.scope='@live' AND s.kind='Receipts' AND NOT EXISTS(SELECT 1 FROM scope_slot h WHERE (h.scope,h.a,h.id)=('{BUCKET_RECORDS}',s.a,s.id)) ON CONFLICT DO NOTHING;
         INSERT INTO projection_dirty SELECT t.a,t.conversation FROM thread_triage t WHERE t.bucket='receipts_records' AND EXISTS(SELECT 1 FROM scope_slot s WHERE (s.scope,s.a,s.id)=('@live',t.a,t.conversation)) AND NOT EXISTS(SELECT 1 FROM scope_slot h WHERE (h.scope,h.a,h.id)=('{BUCKET_RECORDS}',t.a,t.conversation)) ON CONFLICT DO NOTHING;"
    ))?;
    Ok(())
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;
    use inbox_api::mail::MailAction;
    use inbox_source as s;
    use std::path::PathBuf;

    struct Profile(PathBuf);
    impl Profile {
        fn new(name: &str) -> Self {
            // Counted: a Mac's clock can give two threads the same number.
            static MADE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
            let n = MADE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
            Self(std::env::temp_dir().join(format!("inbox-triage-{name}-{}-{stamp}-{n}", std::process::id())))
        }
    }
    impl Drop for Profile {
        fn drop(&mut self) {
            let _gone = std::fs::remove_dir_all(&self.0);
        }
    }

    fn now() -> i64 {
        inbox_api::LocalClock::now().now_ms
    }

    /// A store with one account whose conversations keep the category they come with (no
    /// provider filing), in its inbox.
    fn store(name: &str) -> (Profile, Store) {
        let dir = Profile::new(name);
        let mut st = Store::create(&dir.0, None, true).expect("create");
        st.init_credentials().expect("creds");
        st.init_google().expect("google");
        st.init_outbox().expect("outbox");
        st.init_submissions().expect("submissions");
        st.init_attachments().expect("attachments");
        st.init_search().expect("search");
        st.init_wishlist().expect("wishlist");
        st.enable_projection(0).expect("projection");
        let d = s::Discovery {
            account: "acct1".into(),
            name: "Personal".into(),
            source_kind: "synthetic".into(),
            identity: s::Actor { name: "Test Owner".into(), endpoint: Some("owner@example.test".into()) },
            mark_hue: 0.5,
            filing: s::Filing::Labels,
            capabilities: vec![(s::Feature::Archive, s::Support::Native)],
            stream: "main".into(),
            collections: vec![
                s::Collection { key: "acct1:inbox".into(), name: "Inbox".into(), role: s::Role::Inbox },
                s::Collection { key: "acct1:all".into(), name: "All Mail".into(), role: s::Role::All },
            ],
            label_colors: vec![],
        };
        st.register(&d).expect("register");
        (dir, st)
    }

    fn mail(st: &mut Store, conv: &str, entry: &str, from: &str, category: &str, inbox: bool) {
        let at = now() - 60_000;
        let page = s::ChangePage {
            changes: vec![
                s::Change::Conversation(s::Conversation { key: conv.into(), title: format!("Subject {conv}"), last_ms: at, category: category.into(), team: false }),
                s::Change::Entry(s::Entry {
                    size_estimate: None,
                    key: entry.into(),
                    conversation: conv.into(),
                    author: s::Actor { name: from.into(), endpoint: Some(format!("{from}@example.com")) },
                    to: vec![],
                    cc: vec![],
                    date_ms: at,
                    preview: "Hello".into(),
                    unread: true,
                    starred: false,
                    collections: if inbox { vec!["acct1:inbox".into(), "acct1:all".into()] } else { vec!["acct1:all".into()] },
                    parts: vec![],
                    quoted: None,
                    invite: None,
                }),
            ],
            end: s::PageEnd::Complete("1".into()),
        };
        st.ingest("acct1", "main", page).expect("ingest");
    }

    /// Where the projection lists a conversation: (scope, kind) of its Aplos row(s).
    fn rows(st: &Store, conv: &str) -> Vec<(String, String)> {
        st.db
            .prepare("SELECT scope,kind FROM scope_slot WHERE a='acct1' AND id=?1 AND (scope='@home' OR scope LIKE '@bucket:%') ORDER BY scope")
            .unwrap()
            .query_map([conv], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap()
    }

    fn rec(conv: &str, job: AplosJob) -> TriageRecord {
        TriageRecord {
            account: "acct1".into(),
            conversation: conv.into(),
            job,
            bucket: job.default_bucket(),
            section: job.default_section(),
            treatment: job.default_treatment(),
            state: TriageState::Ready,
            decided_by: DecidedBy::Decisions,
            confidence: 0.9,
            sure: true,
            short_summary: Some(format!("Summary of {conv}")),
            ..TriageRecord::default()
        }
    }

    #[test]
    fn the_table_set_is_recorded() {
        let (_d, st) = store("shape");
        st.check_shape().expect("TABLES, SCHEMA and SHAPES agree, and every table is classified");
        assert_eq!(crate::table_kind("triage_fts_data"), Some(crate::TableKind::Derived));
        assert_eq!(crate::table_kind("thread_triage"), Some(crate::TableKind::Precious));
        assert_eq!(crate::table_kind("triage_queue"), Some(crate::TableKind::State));
    }

    #[test]
    fn filing_places_home_and_buckets_without_triage() {
        let (_d, mut st) = store("fallback");
        mail(&mut st, "c-person", "e1", "ann", "People", true);
        mail(&mut st, "c-ship", "e2", "ship", "Deliveries", true);
        mail(&mut st, "c-news", "e3", "news", "Newsletters", true);
        mail(&mut st, "c-receipt", "e4", "shop", "Receipts", true);
        mail(&mut st, "c-promo", "e5", "promo", "Promotions", true);
        mail(&mut st, "c-old-receipt", "e6", "shop", "Receipts", false);
        mail(&mut st, "c-old-person", "e7", "bob", "People", false);
        assert_eq!(rows(&st, "c-person"), [("@home".into(), "needs_you".into())]);
        assert_eq!(rows(&st, "c-ship"), [("@home".into(), "updates".into())]);
        assert_eq!(rows(&st, "c-news"), [("@bucket:newsletters".into(), "Newsletters".into())]);
        assert_eq!(rows(&st, "c-receipt"), [("@bucket:records".into(), "Receipts".into())]);
        assert_eq!(rows(&st, "c-promo"), [("@bucket:everything_else".into(), "Promotions".into())]);
        // Records is a filing cabinet (from All mail); Home is the inbox's alone.
        assert_eq!(rows(&st, "c-old-receipt"), [("@bucket:records".into(), "Receipts".into())]);
        assert!(rows(&st, "c-old-person").is_empty());
        let t = now();
        assert_eq!(st.aplos_scope_count(HOME_SCOPE, t).unwrap().total, 2);
        assert_eq!(st.aplos_scope_count(BUCKET_RECORDS, t).unwrap().total, 2);
        assert_eq!(st.aplos_scope_count(BUCKET_NEWSLETTERS, t).unwrap().unread, 1);
    }

    /// Done, a star or Read asked for in Home or one of the sidebar's places reaches the mail
    /// it is about: those scopes are no mailbox a message is in, so they name the same messages
    /// the inbox (or, for Receipts, All mail) does.
    #[test]
    fn an_action_in_a_sidebar_place_takes_its_messages() {
        let (_d, mut st) = store("targets");
        st.init_local_journal().unwrap();
        mail(&mut st, "c-person", "e1", "ann", "People", true);
        mail(&mut st, "c-news", "e2", "news", "Newsletters", true);
        mail(&mut st, "c-promo", "e3", "promo", "Promotions", true);
        // An older message of the same conversation, filed already: not the inbox's to take.
        mail(&mut st, "c-promo", "e3-filed", "promo", "Promotions", false);
        mail(&mut st, "c-receipt", "e4", "shop", "Receipts", true);
        mail(&mut st, "c-old-receipt", "e5", "shop", "Receipts", false);
        for (scope, conv, ids) in [
            (HOME_SCOPE, "c-person", vec!["e1"]),
            (BUCKET_NEWSLETTERS, "c-news", vec!["e2"]),
            (BUCKET_EVERYTHING_ELSE, "c-promo", vec!["e3"]),
            (BUCKET_RECORDS, "c-receipt", vec!["e4"]),
            (BUCKET_RECORDS, "c-old-receipt", vec!["e5"]),
        ] {
            assert_eq!(st.scoped_targets(scope, "acct1", conv).unwrap(), ids, "{conv} in {scope}");
        }
        // Nothing is taken from a place it isn't in.
        assert!(st.scoped_targets(BUCKET_NEWSLETTERS, "acct1", "c-promo").unwrap().is_empty());
        // And it is done: the promotion leaves its place, and Undo brings it back.
        let op = st.local_edit(&[("acct1".into(), "e3".into())], BUCKET_EVERYTHING_ELSE, inbox_api::mail::Edit::Archive).unwrap().expect("something changed");
        assert!(rows(&st, "c-promo").is_empty());
        st.local_undo(op).unwrap();
        assert_eq!(rows(&st, "c-promo"), [("@bucket:everything_else".into(), "Promotions".into())]);
    }

    /// One account that files in folders and one with labels, both of which the app may change.
    fn real_accounts(name: &str) -> (Profile, Store) {
        let (dir, mut st) = store(name);
        st.db.execute("INSERT INTO accounts VALUES('im','Work','imap','im','im@example.com',180,'folders',1)", []).unwrap();
        st.db.execute("INSERT INTO imap_accounts(a,host,port,tls,username,credential,fixture_file,server_caps) VALUES('im','imap.example.com',993,'implicit','im','cred-im',0,'UIDPLUS MOVE')", []).unwrap();
        st.db.execute("INSERT INTO accounts VALUES('gg','Home','google','gg','gg@example.com',220,'labels',1)", []).unwrap();
        st.db.execute("INSERT INTO google_accounts VALUES('gg','client.json',NULL,'cred-gg',0)", []).unwrap();
        st.db.execute("INSERT INTO modify_grant(a,enabled) VALUES('gg',1)", []).unwrap();
        let folders = [("im:inbox", "inbox"), ("im:archive", "archive"), ("im:trash", "trash"), ("im:sent", "sent"), ("im:junk", "junk"), ("im:taxes", "custom")];
        let labels = [("gg:g:l:INBOX", "inbox"), ("gg:g:l:TRASH", "trash"), ("gg:g:l:SENT", "sent"), ("gg:g:l:SPAM", "junk")];
        for (a, boxes) in [("im", &folders[..]), ("gg", &labels[..])] {
            for (id, role) in boxes {
                st.db.execute("INSERT INTO collections VALUES(?1,?2,?3,?4)", params![a, id, role, role]).unwrap();
            }
        }
        let writable: Vec<s::WritableFolder> = folders.iter().map(|(id, _)| s::WritableFolder { id: (*id).into(), read: true, star: true }).collect();
        st.set_write_folders("im", Some("im:archive"), Some("im:trash"), &writable).unwrap();
        (dir, st)
    }

    /// A conversation the person put in a place: its messages and the mailbox each is in.
    fn put(st: &mut Store, a: &str, conv: &str, bucket: SidebarBucket, mail: &[(&str, &str)], t: i64) {
        let mut changes = vec![s::Change::Conversation(s::Conversation { key: conv.into(), title: conv.into(), last_ms: t - 60_000, category: "Promotions".into(), team: false })];
        changes.extend(mail.iter().map(|(entry, held)| {
            s::Change::Entry(s::Entry {
                size_estimate: None,
                key: (*entry).into(),
                conversation: conv.into(),
                author: s::Actor { name: "Shop".into(), endpoint: Some("shop@example.com".into()) },
                to: vec![],
                cc: vec![],
                date_ms: t - 60_000,
                preview: "Hello".into(),
                unread: true,
                starred: false,
                collections: held.split(' ').filter(|b| !b.is_empty()).map(Into::into).collect(),
                parts: vec![],
                quoted: None,
                invite: None,
            })
        }));
        st.ingest(a, "main", s::ChangePage { changes, end: s::PageEnd::Complete("1".into()) }).unwrap();
        st.set_triage_override(&TriageFeedback { thread_key: inbox_api::Key::new(a, conv), bucket: Some(bucket), section: None, treatment: None, remember_sender: false }, t).unwrap();
    }

    /// From All mail, Done and a search of all mail, the person's own mail stays in Sent and in
    /// Drafts: marked as spam, done or moved, and by one conversation or all of them at once. Delete
    /// takes the conversation whole.
    #[test]
    fn ones_own_mail_stays_where_it_is_from_all_mail_and_done() {
        let (_d, mut st) = real_accounts("own");
        let t = now();
        for (a, id) in [("im", "im:drafts"), ("gg", "gg:g:l:DRAFT")] {
            st.db.execute("INSERT INTO collections VALUES(?1,?2,'Drafts','drafts')", [a, id]).unwrap();
        }
        let role = |st: &Store, a: &str, conv: &str, scope: &str| st.scoped_targets(scope, a, conv).unwrap();
        for a in ["im", "gg"] {
            let (inbox, filed, sent, drafts) = if a == "im" { ("im:inbox", "im:archive", "im:sent", "im:drafts") } else { ("gg:g:l:INBOX", "", "gg:g:l:SENT", "gg:g:l:DRAFT") };
            let moved = MailAction::Move { collection: "im:taxes".into() };
            for (n, scope) in ["@live", "@archive"].into_iter().enumerate() {
                for (i, act) in [MailAction::Spam(true), moved.clone(), MailAction::Archive].into_iter().enumerate() {
                    if a == "gg" && act == moved {
                        continue;
                    }
                    let conv = format!("{a}-{n}-{i}");
                    let id = |place: &str| format!("{a}:{place}:1:{n}{i}");
                    let (came, old, reply, draft) = (id("inbox"), id("archive"), id("sent"), id("drafts"));
                    // In All mail one message is in the inbox still; in Done all that came is filed.
                    let mut mail = vec![(old.as_str(), filed), (reply.as_str(), sent), (draft.as_str(), drafts)];
                    if scope == "@live" {
                        mail.push((came.as_str(), inbox));
                    }
                    put(&mut st, a, &conv, SidebarBucket::EverythingElse, &mail, t);
                    let ids = st.action_targets(scope, &act, a, &conv).unwrap();
                    assert!(!ids.contains(&reply) && !ids.contains(&draft), "{act:?} of {conv} in {scope}: {ids:?}");
                    if act == MailAction::Archive {
                        assert_eq!(ids, if scope == "@live" { vec![came.clone()] } else { vec![] }, "{conv}: the inbox's alone");
                    } else {
                        assert!(ids.contains(&old), "{act:?} of {conv} in {scope}: {ids:?}");
                    }
                    let all = st.action_targets_all(scope, &act, a).unwrap();
                    assert_eq!(all.iter().find(|(c, _)| *c == conv).map_or(&[][..], |(_, ids)| ids), ids, "{act:?} of all in {scope}");
                    if !ids.is_empty() {
                        st.queue_mail(a, &conv, &ids, &act, t).unwrap();
                    }
                    assert_eq!((role(&st, a, &conv, "@sent"), role(&st, a, &conv, "@drafts")), (vec![reply.clone()], vec![draft.clone()]), "{act:?} of {conv} in {scope}");
                }
            }
            // Deleted, it goes whole.
            let conv = format!("{a}-gone");
            let (came, reply) = (format!("{a}:inbox:1:90"), format!("{a}:sent:1:90"));
            put(&mut st, a, &conv, SidebarBucket::EverythingElse, &[(&came, inbox), (&reply, sent)], t);
            assert_eq!(st.action_targets("@live", &MailAction::Trash, a, &conv).unwrap(), [came, reply]);
            // Nothing in it but what the person sent: that is what they mean, but never a draft.
            let conv = format!("{a}-own");
            let (reply, draft) = (format!("{a}:sent:1:91"), format!("{a}:drafts:1:91"));
            put(&mut st, a, &conv, SidebarBucket::EverythingElse, &[(&reply, sent), (&draft, drafts)], t);
            assert_eq!(st.action_targets("@live", &MailAction::Spam(true), a, &conv).unwrap(), [reply]);
        }
    }

    /// All of a place moved, on an account with labels: out of the label it was picked in, and the
    /// inbox keeps it; out of the inbox from there; out of nothing from All mail.
    #[test]
    fn all_of_a_label_moved_leaves_that_label_and_not_the_inbox() {
        for (n, (from, stays)) in [("gg:g:l:Work", ["gg:g:l:INBOX"].as_slice()), ("@inboxes", &["gg:g:l:Work"]), ("@live", &["gg:g:l:INBOX", "gg:g:l:Work"])].into_iter().enumerate() {
            let (_d, mut st) = real_accounts(&format!("move-{n}"));
            let t = now();
            for id in ["gg:g:l:Work", "gg:g:l:Home"] {
                st.db.execute("INSERT INTO collections VALUES('gg',?1,?1,'custom')", [id]).unwrap();
            }
            put(&mut st, "gg", "c", SidebarBucket::EverythingElse, &[("gg:m:1", "gg:g:l:INBOX gg:g:l:Work")], t);
            let act = MailAction::Move { collection: "gg:g:l:Home".into() };
            let targets = st.action_targets_all(from, &act, "gg").unwrap();
            assert_eq!(targets.len(), 1, "{from}");
            let (op, _) = st.queue_mail_set("gg", &targets, &act, Some(from), t).unwrap().expect("queued for the server");
            let held = |st: &Store| ["gg:g:l:INBOX", "gg:g:l:Work", "gg:g:l:Home"].into_iter().filter(|b| !st.scoped_targets(b, "gg", "c").unwrap().is_empty()).collect::<Vec<_>>();
            assert_eq!(held(&st), [stays, &["gg:g:l:Home"]].concat(), "from {from}");
            st.undo_mail(op, t).unwrap();
            assert_eq!(held(&st), ["gg:g:l:INBOX", "gg:g:l:Work"], "undone, from {from}");
        }
    }

    /// On the accounts people really have, one that files in folders and one with labels: from each
    /// of the sidebar's places, what Done and Delete take, that it is queued for the server, and
    /// that Undo puts it all back.
    #[test]
    fn done_delete_and_undo_from_the_sidebar_on_real_accounts() {
        let (_d, mut st) = real_accounts("real");
        let t = now();
        let places = |st: &Store, a: &str, conv: &str| -> Vec<String> {
            st.db.prepare("SELECT scope FROM scope_slot WHERE a=?1 AND id=?2 AND (scope LIKE '@bucket:%' OR scope='@sent') ORDER BY scope").unwrap().query_map([a, conv], |r| r.get(0)).unwrap().collect::<rusqlite::Result<_>>().unwrap()
        };
        let three = [("news", BUCKET_NEWSLETTERS, SidebarBucket::Newsletters), ("receipt", BUCKET_RECORDS, SidebarBucket::ReceiptsRecords), ("other", BUCKET_EVERYTHING_ELSE, SidebarBucket::EverythingElse)];
        for a in ["im", "gg"] {
            let (inbox, sent, filed) = if a == "im" { ("im:inbox", "im:sent", "im:taxes") } else { ("gg:g:l:INBOX", "gg:g:l:SENT", "") };
            for (n, (conv, scope, bucket)) in three.into_iter().enumerate() {
                let conv = format!("{a}-{conv}");
                // It came to the inbox, and the person answered it.
                let (came, reply) = (format!("{a}:inbox:1:{n}"), format!("{a}:sent:1:{n}"));
                put(&mut st, a, &conv, bucket, &[(&came, inbox), (&reply, sent)], t);
                let there = places(&st, a, &conv);
                assert_eq!(there, [scope, "@sent"], "{conv}");
                let records = scope == BUCKET_RECORDS;

                // Done: what came, never the person's answer. A receipt stays in Receipts.
                let ids = st.action_targets(scope, &MailAction::Archive, a, &conv).unwrap();
                assert_eq!(ids, [came.clone()], "{conv}");
                let op = st.queue_mail(a, &conv, &ids, &MailAction::Archive, t).unwrap().expect("Done is queued for the server");
                assert_eq!(places(&st, a, &conv), if records { vec![scope, "@sent"] } else { vec!["@sent"] }, "{conv} done");
                assert!(st.scoped_targets("@inboxes", a, &conv).unwrap().is_empty());
                st.undo_mail(op, t).unwrap();
                assert_eq!(places(&st, a, &conv), there, "{conv} undone");
                assert_eq!(st.scoped_targets("@inboxes", a, &conv).unwrap(), [came.clone()]);

                // Delete: the inbox's from the two places made of it; the whole of a receipt.
                let ids = st.action_targets(scope, &MailAction::Trash, a, &conv).unwrap();
                assert_eq!(ids, if records { vec![came.clone(), reply.clone()] } else { vec![came.clone()] }, "{conv}");
                let op = st.queue_mail(a, &conv, &ids, &MailAction::Trash, t).unwrap().expect("Delete is queued for the server");
                assert_eq!(places(&st, a, &conv), if records { vec![] } else { vec!["@sent"] }, "{conv} deleted");
                st.undo_mail(op, t).unwrap();
                assert_eq!(places(&st, a, &conv), there, "{conv} back");

                // A move takes the answer along only where it is a label.
                let to = MailAction::Move { collection: "im:taxes".into() };
                let ids = st.action_targets(scope, &to, a, &conv).unwrap();
                assert_eq!(ids.contains(&reply), records && a == "gg", "{conv} moved");
            }
            // A receipt filed long ago: Done has nothing left to do, and changes nothing.
            let (conv, old) = (format!("{a}-old"), format!("{a}:filed:1:9"));
            put(&mut st, a, &conv, SidebarBucket::ReceiptsRecords, &[(&old, filed)], t);
            assert_eq!(places(&st, a, &conv), [BUCKET_RECORDS]);
            assert!(st.action_targets(BUCKET_RECORDS, &MailAction::Archive, a, &conv).unwrap().is_empty());
            assert_eq!(st.queue_mail(a, &conv, &[], &MailAction::Archive, t).unwrap(), None);
            assert_eq!(st.action_targets(BUCKET_RECORDS, &MailAction::Star(true), a, &conv).unwrap(), [old]);
            // All of Receipts at once: Done finds the one still in the inbox, Delete both.
            assert_eq!(st.action_targets_all(BUCKET_RECORDS, &MailAction::Archive, a).unwrap().len(), 1);
            assert_eq!(st.action_targets_all(BUCKET_RECORDS, &MailAction::Trash, a).unwrap().len(), 2);
        }
    }

    /// The answer to a move is lost, and both folders are read before the move is looked for: the mail is
    /// gone from the first and new in the other. Then the move is found. The mail stays, once.
    #[test]
    fn a_move_found_after_both_folders_were_read_keeps_its_mail() {
        for (n, read) in ["neither", "first", "second", "both"].into_iter().enumerate() {
            let (_d, mut st) = real_accounts(&format!("found-{n}"));
            let (t, came, went) = (now(), "im:inbox:1:1", "im:archive:1:7");
            put(&mut st, "im", "c", SidebarBucket::Newsletters, &[(came, "im:inbox")], t);
            let done = st.queue_mail("im", "c", &[came.to_owned()], &MailAction::Archive, t).unwrap().unwrap();
            st.db.execute("UPDATE write_job SET state='uncertain'", []).unwrap();
            if matches!(read, "second" | "both") {
                put(&mut st, "im", "c", SidebarBucket::Newsletters, &[(went, "im:archive")], t);
            }
            if matches!(read, "first" | "both") {
                st.ingest_target("im", vec![s::Change::RemoveEntry(came.into())]).unwrap();
            }
            let job = st.receipt(done).unwrap().remove(0);
            st.finish_write(&job, "applied", Some(went)).unwrap();
            let here: Vec<String> = st.known("im").unwrap().into_iter().map(|k| k.1).collect();
            // (Not here yet: the folder's next round brings it, as any new mail.)
            let expected: &[&str] = if read == "first" { &[] } else { &[went] };
            assert_eq!(here, expected, "{read} read before");
        }
    }

    /// Done, and then deleted while that is still on its way: it goes to the Trash behind it, from where
    /// it is then. It was refused, and with it all that was picked beside it.
    #[test]
    fn a_second_move_goes_behind_the_first() {
        for (n, (state, ends)) in [("queued", "applied"), ("handed", "applied"), ("sending", "applied"), ("uncertain", "satisfied")].into_iter().enumerate() {
            let (_d, mut st) = real_accounts(&format!("behind-{n}"));
            let (t, came) = (now(), "im:inbox:1:1");
            put(&mut st, "im", "c", SidebarBucket::Newsletters, &[(came, "im:inbox")], t);
            let ids = [came.to_owned()];
            let done = st.queue_mail("im", "c", &ids, &MailAction::Archive, t).unwrap().unwrap();
            st.db.execute("UPDATE write_job SET state=?1", [state]).unwrap();
            let op = st.queue_mail("im", "c", &ids, &MailAction::Trash, t).unwrap().unwrap_or_else(|| panic!("nothing asked while its move is {state}"));
            assert_eq!(st.scoped_targets("@trash", "im", "c").unwrap(), [came], "{state}");
            assert_eq!(st.queue_mail("im", "c", &ids, &MailAction::Trash, t).unwrap(), None, "once is enough");
            let first = st.receipt(done).unwrap().remove(0);
            st.db.execute("UPDATE write_job SET state='sending' WHERE j=?1", [first.id]).unwrap();
            st.finish_write(&first, ends, Some("im:archive:1:7")).unwrap();
            let next = st.next_write("im", 0).unwrap().expect("the Trash");
            assert_eq!((next.op, next.entry.as_str(), next.dest.as_str(), next.state.as_str()), (op, "im:archive:1:7", "im:trash", "queued"), "{state}");
            assert_eq!(next.patches, [("box:im:archive".into(), true, false), ("box:im:trash".into(), false, true)]);
        }
    }

    /// Done, taken back, and deleted, before any of it has gone through. The Done never happened, so there
    /// is nothing to undo, and the mail is where it was: the Delete goes from there. (It was said to have
    /// changed on the server.) Where the Done did happen elsewhere, nobody can say, and they are told.
    #[test]
    fn a_change_behind_an_undo_of_nothing_is_made() {
        for (n, (ends, expected)) in [("canceled", "queued"), ("rejected", "queued"), ("applied", "waiting"), ("satisfied", "conflict"), ("gone", "conflict")].into_iter().enumerate() {
            let (_d, mut st) = real_accounts(&format!("behind-undo-{n}"));
            let (t, came) = (now(), "im:inbox:1:1");
            put(&mut st, "im", "c", SidebarBucket::Newsletters, &[(came, "im:inbox")], t);
            let ids = [came.to_owned()];
            let done = st.queue_mail("im", "c", &ids, &MailAction::Archive, t).unwrap().unwrap();
            st.db.execute("UPDATE write_job SET state='uncertain'", []).unwrap();
            st.undo_mail(done, t).unwrap().unwrap();
            let op = st.queue_mail("im", "c", &ids, &MailAction::Trash, t).unwrap().unwrap();
            let first = st.receipt(done).unwrap().remove(0);
            assert!(first.undo_requested);
            let (state, why) = if ends == "rejected" { ("conflict", Some("no")) } else { (ends, None) };
            st.finish_write_reason(&first, state, (ends == "applied").then_some("im:archive:1:7"), why).unwrap();
            let last = st.receipt(op).unwrap().remove(0);
            assert_eq!(last.state, expected, "the first was {ends}");
            if expected == "queued" {
                let next = st.next_write("im", 0).unwrap().expect("the Delete");
                assert_eq!((next.op, next.entry.as_str(), next.dest.as_str()), (op, came, "im:trash"));
                assert_eq!(next.patches, [("box:im:inbox".into(), true, false), ("box:im:trash".into(), false, true)]);
            }
        }
    }

    /// Whatever the second change is, it goes from where the first takes the mail.
    #[test]
    fn spam_and_every_move_go_behind_the_first() {
        let to = |b: &str| MailAction::Move { collection: b.into() };
        for (n, (act, dest)) in [(MailAction::Spam(true), "im:junk"), (to("im:taxes"), "im:taxes"), (to("im:inbox"), "im:inbox")].into_iter().enumerate() {
            let (_d, mut st) = real_accounts(&format!("each-behind-{n}"));
            let (t, came) = (now(), "im:inbox:1:1");
            put(&mut st, "im", "c", SidebarBucket::Newsletters, &[(came, "im:inbox")], t);
            let ids = [came.to_owned()];
            let done = st.queue_mail("im", "c", &ids, &MailAction::Archive, t).unwrap().unwrap();
            st.db.execute("UPDATE write_job SET state='uncertain'", []).unwrap();
            let op = st.queue_mail("im", "c", &ids, &act, t).unwrap().unwrap_or_else(|| panic!("{act:?} did nothing"));
            let first = st.receipt(done).unwrap().remove(0);
            assert!(!first.undo_requested, "{act:?} doesn't take it back");
            st.finish_write(&first, "applied", Some("im:archive:1:7")).unwrap();
            let next = st.next_write("im", 0).unwrap().expect("the second");
            assert_eq!((next.op, next.entry.as_str(), next.dest.as_str()), (op, "im:archive:1:7", dest));
        }
    }

    /// Out of the Trash, and deleted or done again before that has gone through: it isn't in the Trash
    /// any more, whatever its key says. It was refused as "already in Trash".
    #[test]
    fn mail_on_its_way_out_of_the_trash_can_be_deleted_or_done() {
        for (n, (act, dest)) in [(MailAction::Trash, "im:trash"), (MailAction::Archive, "im:archive")].into_iter().enumerate() {
            let (_d, mut st) = real_accounts(&format!("out-of-trash-{n}"));
            let (t, there) = (now(), "im:trash:1:1");
            put(&mut st, "im", "c", SidebarBucket::Newsletters, &[(there, "im:trash")], t);
            let ids = [there.to_owned()];
            if act == MailAction::Trash {
                assert!(st.queue_mail("im", "c", &ids, &act, t).is_err(), "there it does nothing to see");
            }
            let back = st.queue_mail("im", "c", &ids, &MailAction::Move { collection: "im:inbox".into() }, t).unwrap().unwrap();
            st.db.execute("UPDATE write_job SET state='sending'", []).unwrap();
            let op = st.queue_mail("im", "c", &ids, &act, t).unwrap_or_else(|e| panic!("{act:?}: {e}")).unwrap_or_else(|| panic!("{act:?} did nothing"));
            let first = st.receipt(back).unwrap().remove(0);
            st.finish_write(&first, "applied", Some("im:inbox:1:9")).unwrap();
            let next = st.next_write("im", 0).unwrap().expect("the second");
            assert_eq!((next.op, next.entry.as_str(), next.dest.as_str()), (op, "im:inbox:1:9", dest));
        }
    }

    /// The same between two computers: a change that waits comes over after the one before it has ended
    /// there. An undo of nothing is nothing; what the person asked for goes on, or they are told.
    #[test]
    fn a_change_that_waits_comes_over_as_what_it_is() {
        use crate::repl::HandedJob;
        for (n, (ended, change, undo)) in [("applied", "queued", "queued"), ("satisfied", "queued", "canceled"), ("canceled", "conflict", "canceled"), ("conflict", "conflict", "conflict")].into_iter().enumerate() {
            for (is_undo, expected) in [(false, change), (true, undo)] {
                let (_d, mut st) = real_accounts(&format!("over-{n}-{is_undo}"));
                let (t, came) = (now(), "im:inbox:1:1");
                put(&mut st, "im", "c", SidebarBucket::Newsletters, &[(came, "im:inbox")], t);
                st.init_mesh_store().unwrap();
                st.set_led("im", &crate::repl::Led { term: 1, server: "here".into() }).unwrap();
                let job = |j: i64, dest: &str, from: &str| HandedJob {
                    j,
                    group: j,
                    entry: came.into(),
                    thread: "c".into(),
                    verb: "move".into(),
                    dest: dest.into(),
                    patches: vec![(format!("box:{from}"), true, false), (format!("box:{dest}"), false, true)],
                    inverse: None,
                    wait_for: None,
                    created_ms: t,
                    term: 1,
                };
                st.accept_jobs("im", "other", &[job(1, "im:archive", "im:inbox")], t).unwrap();
                st.db.execute("UPDATE write_job SET state=?1", [ended]).unwrap();
                let second = HandedJob { inverse: is_undo.then_some(1), wait_for: Some(1), ..job(2, if is_undo { "im:inbox" } else { "im:trash" }, "im:archive") };
                st.accept_jobs("im", "other", &[second], t).unwrap();
                let state: String = st.db.query_row("SELECT state FROM write_job ORDER BY j DESC LIMIT 1", [], |r| r.get(0)).unwrap();
                assert_eq!(state, expected, "the first was {ended}, undo: {is_undo}");
            }
        }
    }

    /// Three changes to one mail, each behind the one before. Only an undo of the first says that it is
    /// taken back. Where the first comes to nothing, the person hears of each of the others.
    #[test]
    fn what_waits_behind_a_change_is_never_dropped_without_a_word() {
        for (n, (ends, expected)) in [("applied", ["queued", "waiting"]), ("satisfied", ["queued", "waiting"]), ("conflict", ["conflict", "conflict"]), ("canceled", ["conflict", "conflict"])].into_iter().enumerate() {
            let (_d, mut st) = real_accounts(&format!("three-{n}"));
            let (t, came) = (now(), "im:inbox:1:1");
            put(&mut st, "im", "c", SidebarBucket::Newsletters, &[(came, "im:inbox")], t);
            let ids = [came.to_owned()];
            let first = st.queue_mail("im", "c", &ids, &MailAction::Archive, t).unwrap().unwrap();
            st.db.execute("UPDATE write_job SET state='uncertain'", []).unwrap();
            let second = st.queue_mail("im", "c", &ids, &MailAction::Trash, t).unwrap().unwrap();
            let third = st.queue_mail("im", "c", &ids, &MailAction::Move { collection: "im:taxes".into() }, t).unwrap().unwrap();
            let job = st.receipt(first).unwrap().remove(0);
            assert!(!job.undo_requested, "nobody took it back");
            st.finish_write(&job, ends, matches!(ends, "applied" | "satisfied").then_some("im:archive:1:7")).unwrap();
            assert_eq!([second, third].map(|op| st.receipt(op).unwrap().remove(0).state), expected, "the first was {ends}");
        }
        let (_d, mut st) = real_accounts("taken-back");
        let (t, came) = (now(), "im:inbox:1:1");
        put(&mut st, "im", "c", SidebarBucket::Newsletters, &[(came, "im:inbox")], t);
        let first = st.queue_mail("im", "c", &[came.to_owned()], &MailAction::Archive, t).unwrap().unwrap();
        st.db.execute("UPDATE write_job SET state='uncertain'", []).unwrap();
        let undo = st.undo_mail(first, t).unwrap().unwrap();
        let job = st.receipt(first).unwrap().remove(0);
        assert!(job.undo_requested, "it was taken back");
        st.finish_write(&job, "canceled", None).unwrap();
        assert_eq!(st.receipt(undo).unwrap().remove(0).state, "canceled", "nothing was done, so nothing is undone");
    }

    /// Undo on a change that waits for the one before it: it is taken back, and the one before it stands.
    /// It was refused until the server had answered.
    #[test]
    fn a_change_that_waits_can_be_undone() {
        for (n, (act, back)) in [(MailAction::Move { collection: "im:inbox".into() }, "@inboxes"), (MailAction::Trash, "@trash")].into_iter().enumerate() {
            let (_d, mut st) = real_accounts(&format!("undo-waits-{n}"));
            let (t, came) = (now(), "im:inbox:1:1");
            put(&mut st, "im", "c", SidebarBucket::Newsletters, &[(came, "im:inbox")], t);
            let ids = [came.to_owned()];
            let done = st.queue_mail("im", "c", &ids, &MailAction::Archive, t).unwrap().unwrap();
            st.db.execute("UPDATE write_job SET state='sending'", []).unwrap();
            let op = st.queue_mail("im", "c", &ids, &act, t).unwrap().unwrap();
            assert_eq!(st.scoped_targets(back, "im", "c").unwrap(), [came]);
            st.undo_mail(op, t).unwrap_or_else(|e| panic!("{act:?}: {e}"));
            assert!(st.scoped_targets(back, "im", "c").unwrap().is_empty(), "{act:?}");
            assert_eq!(st.scoped_targets("@archive", "im", "c").unwrap(), [came], "it is done, as before");
            let first = st.receipt(done).unwrap().remove(0);
            st.finish_write(&first, "applied", Some("im:archive:1:7")).unwrap();
            assert!(st.next_write("im", 0).unwrap().is_none(), "and nothing more is sent");
        }
    }

    /// Mail asked back into the inbox while its move out is still on its way: it comes back behind
    /// that move, wherever the move is just then. It was called done, and the mail stayed away.
    #[test]
    fn mail_asked_back_while_it_leaves_comes_back() {
        for (n, state) in ["queued", "handed", "sending", "uncertain"].into_iter().enumerate() {
            let (_d, mut st) = real_accounts(&format!("back-{n}"));
            let (t, came, back) = (now(), "im:inbox:1:1", MailAction::Move { collection: "im:inbox".into() });
            put(&mut st, "im", "c", SidebarBucket::Newsletters, &[(came, "im:inbox")], t);
            let ids = [came.to_owned()];
            assert_eq!(st.queue_mail("im", "c", &ids, &back, t).unwrap(), None, "it is there");
            let out = st.queue_mail("im", "c", &ids, &MailAction::Archive, t).unwrap().unwrap();
            st.db.execute("UPDATE write_job SET state=?1", [state]).unwrap();
            assert!(st.scoped_targets("@inboxes", "im", "c").unwrap().is_empty());
            let op = st.queue_mail("im", "c", &ids, &back, t).unwrap().unwrap_or_else(|| panic!("lost while its move is {state}"));
            assert_eq!(st.scoped_targets("@inboxes", "im", "c").unwrap(), [came], "{state}");
            assert_eq!(st.queue_mail("im", "c", &ids, &back, t).unwrap(), None, "once is enough");
            // The server has taken the first: the way back is next, from where the mail is now.
            let first = st.receipt(out).unwrap().remove(0);
            st.db.execute("UPDATE write_job SET state='sending' WHERE j=?1", [first.id]).unwrap();
            st.finish_write(&first, "applied", Some("im:archive:1:7")).unwrap();
            let next = st.next_write("im", 0).unwrap().expect("the way back");
            assert_eq!((next.op, next.entry.as_str(), next.dest.as_str(), next.state.as_str()), (op, "im:archive:1:7", "im:inbox", "queued"));
            assert_eq!(next.patches, [("box:im:archive".into(), true, false), ("box:im:inbox".into(), false, true)]);
        }
    }

    /// A receipt the person answered, then deleted or marked as spam, is gone from Receipts: their
    /// own answer alone is no receipt, whether it was left behind or came later. A star is for what
    /// came, not for their answer.
    #[test]
    fn an_answer_alone_is_no_receipt() {
        let (_d, mut st) = real_accounts("remnants");
        let t = now();
        for a in ["im", "gg"] {
            let (inbox, sent) = if a == "im" { ("im:inbox", "im:sent") } else { ("gg:g:l:INBOX", "gg:g:l:SENT") };
            let listed = |st: &Store, conv: &str| -> bool { st.db.query_row("SELECT EXISTS(SELECT 1 FROM scope_slot WHERE (scope,a,id)=(?1,?2,?3))", [BUCKET_RECORDS, a, conv], |r| r.get(0)).unwrap() };
            let act = |st: &mut Store, conv: &str, act: MailAction| {
                let ids = st.action_targets(BUCKET_RECORDS, &act, a, conv).unwrap();
                let op = st.queue_mail(a, conv, &ids, &act, t).unwrap().expect("queued for the server");
                (ids, op)
            };
            let conv = format!("{a}-spam");
            let (came, reply) = (format!("{a}:inbox:1:1"), format!("{a}:sent:1:1"));
            put(&mut st, a, &conv, SidebarBucket::ReceiptsRecords, &[(&came, inbox), (&reply, sent)], t);
            let (ids, op) = act(&mut st, &conv, MailAction::Star(true));
            assert_eq!(ids, [came.clone()], "{conv}");
            st.undo_mail(op, t).unwrap();
            assert_eq!(st.action_targets(BUCKET_RECORDS, &MailAction::Star(false), a, &conv).unwrap().len(), 2, "a star comes off all of it");
            let (_, op) = act(&mut st, &conv, MailAction::Spam(true));
            assert!(!listed(&st, &conv), "{conv}: spam leaves Receipts");
            st.undo_mail(op, t).unwrap();
            assert!(listed(&st, &conv), "{conv}: and Undo brings it back");

            // Deleted before the answer had been fetched from Sent.
            let conv = format!("{a}-late");
            let (came, reply) = (format!("{a}:inbox:1:2"), format!("{a}:sent:1:2"));
            put(&mut st, a, &conv, SidebarBucket::ReceiptsRecords, &[(&came, inbox)], t);
            act(&mut st, &conv, MailAction::Trash);
            assert!(!listed(&st, &conv));
            put(&mut st, a, &conv, SidebarBucket::ReceiptsRecords, &[(&reply, sent)], t);
            assert!(!listed(&st, &conv), "{conv}: the answer doesn't bring it back");

            // One of two messages deleted: the other is still a receipt, in the inbox or filed.
            let conv = format!("{a}-half");
            let (one, two) = (format!("{a}:inbox:1:3"), format!("{a}:inbox:1:4"));
            put(&mut st, a, &conv, SidebarBucket::ReceiptsRecords, &[(&one, inbox), (&two, inbox)], t);
            st.queue_mail(a, &conv, &[one], &MailAction::Trash, t).unwrap().expect("queued");
            assert!(listed(&st, &conv));
            act(&mut st, &conv, MailAction::Archive);
            assert!(listed(&st, &conv), "{conv}: filed, it is a receipt still");

            // Something the person sent and nobody answered is as it was: listed, and theirs to file.
            let conv = format!("{a}-own");
            let own = format!("{a}:sent:1:5");
            put(&mut st, a, &conv, SidebarBucket::ReceiptsRecords, &[(&own, sent)], t);
            assert!(listed(&st, &conv));
            assert_eq!(st.action_targets(BUCKET_RECORDS, &MailAction::Star(true), a, &conv).unwrap(), [own]);
        }
    }

    fn filing(st: &mut Store, convs: &[&str], section: HomeSection, remember_sender: bool) -> TriageFiled {
        let keys = convs.iter().map(|c| inbox_api::Key::new("acct1", *c)).collect();
        st.file_triage(&TriageFile { keys, to: TriagePlace { bucket: None, section: Some(section) }, remember_sender }, now()).unwrap()
    }

    fn sender_rule_of(st: &Store) -> Option<HomeSection> {
        st.sender_rule("acct1", "ann@example.com", "").unwrap().and_then(|r| r.section)
    }

    #[test]
    fn a_filing_is_taken_back_whole_but_for_what_moved_since() {
        let (_d, mut st) = store("take-back");
        for (c, e) in [("c1", "e1"), ("c2", "e2")] {
            mail(&mut st, c, e, "ann", "People", true);
            st.put_thread_triage(&rec(c, AplosJob::Other), None, now()).unwrap();
        }
        let key = |c: &str| inbox_api::Key::new("acct1", c);
        let before = rows(&st, "c1");

        // Both back to where the sorting has them, and the rule gone.
        let filed = filing(&mut st, &["c1", "c2"], HomeSection::Updates, true);
        assert_eq!(filed.stood.and_then(|p| p.bucket), Some(SidebarBucket::EverythingElse));
        assert_eq!((rows(&st, "c1"), rows(&st, "c2")), (vec![("@home".into(), "updates".into())], vec![("@home".into(), "updates".into())]));
        assert_eq!(sender_rule_of(&st), Some(HomeSection::Updates));
        assert_eq!(st.take_back_triage(&filed.back, now()).unwrap(), []);
        assert_eq!((rows(&st, "c1"), rows(&st, "c2")), (before.clone(), before.clone()));
        assert!(st.triage_override("acct1", "c1").unwrap().is_none(), "nobody has moved it");
        assert_eq!(sender_rule_of(&st), None);

        // The rule before comes back as it was, and one moved again since stays, and is named.
        filing(&mut st, &["c1"], HomeSection::WaitingOn, true);
        let filed = filing(&mut st, &["c1", "c2"], HomeSection::Updates, true);
        filing(&mut st, &["c2"], HomeSection::NeedsYou, false);
        assert_eq!(st.take_back_triage(&filed.back, now()).unwrap(), [key("c2")]);
        assert_eq!((rows(&st, "c1"), rows(&st, "c2")), (vec![("@home".into(), "waiting_on".into())], vec![("@home".into(), "needs_you".into())]));
        assert_eq!(sender_rule_of(&st), Some(HomeSection::WaitingOn));

        // One that's gone isn't counted as moved.
        let some = filing(&mut st, &["c1", "gone"], HomeSection::WaitingOn, false);
        assert_eq!(some.back.moves.iter().map(|m| m.key.id.as_str()).collect::<Vec<_>>(), ["c1"]);
        st.take_back_triage(&some.back, now()).unwrap();

        // Taken back twice does nothing more: neither the mail nor the rule is where it put them.
        assert_eq!(st.take_back_triage(&filed.back, now()).unwrap(), [key("c1"), key("c2")]);
        assert_eq!(sender_rule_of(&st), Some(HomeSection::WaitingOn));
    }

    /// Mail that stood somewhere by its sender's rule goes back to the rule, not to a move of the
    /// person's own: they never moved it.
    #[test]
    fn mail_a_rule_had_placed_goes_back_to_the_rule() {
        let (_d, mut st) = store("back-to-rule");
        mail(&mut st, "c1", "e1", "ann", "People", true);
        let mut by_rule = rec("c1", AplosJob::Other);
        (by_rule.bucket, by_rule.section, by_rule.decided_by) = (SidebarBucket::Home, Some(HomeSection::WaitingOn), DecidedBy::User);
        by_rule.why = Some("Matched remembered rule for ann@example.com".into());
        st.put_thread_triage(&by_rule, None, now()).unwrap();
        let before = st.thread_triage("acct1", "c1").unwrap().expect("sorted").row;
        assert_eq!(before.section, Some(HomeSection::WaitingOn));

        let filed = filing(&mut st, &["c1"], HomeSection::Updates, false);
        assert_eq!(filed.back.moves[0].to, TriagePlace::default(), "the person hadn't moved it");
        st.take_back_triage(&filed.back, now()).unwrap();
        assert!(st.triage_override("acct1", "c1").unwrap().is_none());
        let after = st.thread_triage("acct1", "c1").unwrap().expect("sorted").row;
        assert_eq!((after.section, after.why), (before.section, before.why));
    }

    /// The most that goes at once: there and back in one step each, the rule with it.
    #[test]
    fn a_sender_with_thousands_goes_there_and_back_in_one_step() {
        let (_d, mut st) = store("thousands");
        let convs: Vec<String> = (0..3_000).map(|n| format!("c{n}")).collect();
        for (n, c) in convs.iter().enumerate() {
            mail(&mut st, c, &format!("e{n}"), "ann", "People", true);
        }
        let all: Vec<&str> = convs.iter().map(String::as_str).collect();
        let started = std::time::Instant::now();
        let filed = filing(&mut st, &all, HomeSection::Updates, true);
        let there = started.elapsed();
        let moved = |st: &Store| all.iter().filter(|c| st.triage_override("acct1", c).unwrap().is_some()).count();
        assert_eq!((moved(&st), sender_rule_of(&st)), (3_000, Some(HomeSection::Updates)));
        let started = std::time::Instant::now();
        assert_eq!(st.take_back_triage(&filed.back, now()).unwrap(), []);
        eprintln!("3,000 conversations: there in {there:?}, back in {:?}", started.elapsed());
        assert_eq!((moved(&st), sender_rule_of(&st)), (0, None));
    }

    #[test]
    fn triage_then_the_person_decide_and_injection_never_places() {
        let (_d, mut st) = store("precedence");
        mail(&mut st, "c1", "e1", "ann", "People", true);
        let t = now();
        assert!(matches!(st.put_thread_triage(&rec("c1", AplosJob::Other), None, t).unwrap(), TriageCommit::Written { .. }));
        assert_eq!(rows(&st, "c1"), [("@bucket:everything_else".into(), "People".into())]);
        // The person moves it: above any triage.
        st.set_triage_override(&TriageFeedback { thread_key: inbox_api::Key::new("acct1", "c1"), bucket: None, section: Some(HomeSection::WaitingOn), treatment: None, remember_sender: true }, t).unwrap();
        assert_eq!(rows(&st, "c1"), [("@home".into(), "waiting_on".into())]);
        assert_eq!(st.sender_rule("acct1", "ann@example.com", "").unwrap().and_then(|r| r.section), Some(HomeSection::WaitingOn));
        let row = st.triage_rows(&[("acct1".into(), "c1".into())]).unwrap().remove(&("acct1".into(), "c1".into())).expect("a row");
        assert_eq!((row.bucket, row.section, row.decided_by), (SidebarBucket::Home, Some(HomeSection::WaitingOn), DecidedBy::User));
        // Taken back: triage places it again.
        st.set_triage_override(&TriageFeedback { thread_key: inbox_api::Key::new("acct1", "c1"), bucket: None, section: None, treatment: None, remember_sender: false }, t).unwrap();
        assert_eq!(rows(&st, "c1"), [("@bucket:everything_else".into(), "People".into())]);
        // Suspected prompt injection: the decision is ignored, filing places it, nothing AI shows.
        let mut bad = rec("c1", AplosJob::Record);
        bad.prompt_injection_suspected = true;
        st.put_thread_triage(&bad, None, t).unwrap();
        assert_eq!(rows(&st, "c1"), [("@home".into(), "needs_you".into())]);
        let tt = st.thread_triage("acct1", "c1").unwrap().expect("triage");
        assert!(tt.row.short_summary.is_none() && tt.summary.is_none());
    }

    #[test]
    fn commits_are_fenced_and_reading_is_free() {
        let (_d, mut st) = store("fence");
        mail(&mut st, "c1", "e1", "ann", "People", true);
        let t = now();
        let mut r = rec("c1", AplosJob::Ask);
        r.decided_from_entry = Some("e1".into());
        let TriageCommit::Written { rev } = st.put_thread_triage(&r, Some(0), t).unwrap() else { panic!("written") };
        // Reading advances seen_upto only: same content, no new revision.
        r.seen_upto = Some("e1".into());
        assert_eq!(st.put_thread_triage(&r, None, t).unwrap(), TriageCommit::Unchanged { rev });
        // A writer that read an older revision is refused.
        r.short_summary = Some("Changed".into());
        assert_eq!(st.put_thread_triage(&r, Some(rev + 7), t).unwrap(), TriageCommit::Stale);
        // New mail came after the decision's input: refused.
        mail(&mut st, "c1", "e2", "ann", "People", true);
        assert_eq!(st.put_thread_triage(&r, Some(rev), t).unwrap(), TriageCommit::Stale);
        r.decided_from_entry = Some("e2".into());
        let TriageCommit::Written { rev: next } = st.put_thread_triage(&r, Some(rev), t).unwrap() else { panic!("written") };
        assert!(next > rev && st.triage_rev().unwrap() == next);
        assert_eq!(st.mark_triage_stale(&[("acct1".into(), "c1".into())], t).unwrap(), 1);
    }

    #[test]
    fn actions_search_holds_and_learning() {
        let (_d, mut st) = store("actions");
        mail(&mut st, "c1", "e1", "ann", "People", true);
        let t = now();
        let mut r = rec("c1", AplosJob::Ask);
        let pay = SuggestedAction::new(action_id(ActionKind::PayInvoice, "https://pay.example.com/i/1"), ActionKind::PayInvoice, ActionSlot::RowPrimary, "Pay");
        r.row_actions = vec![pay.clone()];
        r.summary = Some(ThreadSummary { lead: "Invoice from Acme due Friday".into(), facts: vec![SummaryFact { label: "Amount".into(), value: "$42.10".into(), copyable: true }], ..ThreadSummary::default() });
        st.put_thread_triage(&r, None, t).unwrap();
        assert_eq!(st.triage_search("acme invo", 5).unwrap().first().map(|h| h.1.clone()), Some("c1".into()));
        // A search has it while it's in the mail searched, and no longer once it's in Trash or Spam.
        assert_eq!(st.triage_search_live("acme invo", 5).unwrap().len(), 1);
        st.db.execute("DELETE FROM scope_slot WHERE scope='@live' AND id='c1'", []).unwrap();
        assert!(st.triage_search_live("acme invo", 5).unwrap().is_empty());
        assert!(st.mark_triage_action("acct1", "c1", &pay.id, false, t).unwrap());
        let row = st.thread_triage("acct1", "c1").unwrap().expect("triage").row;
        assert!(row.row_actions.is_empty(), "a dismissed action is no longer offered");
        // Held where it shows: a new decision doesn't move it until released.
        assert!(st.hold_triage_placement("acct1", "c1", t + 400).unwrap());
        st.put_thread_triage(&rec("c1", AplosJob::Other), None, t).unwrap();
        assert_eq!(rows(&st, "c1"), [("@home".into(), "needs_you".into())]);
        assert_eq!(st.release_triage_holds(t + 400).unwrap().len(), 1);
        assert_eq!(rows(&st, "c1"), [("@bucket:everything_else".into(), "People".into())]);
        // Three \"see full\" offer a rule, once.
        assert_eq!(st.record_triage_signal("acct1", "c1", "see_full", t).unwrap(), (1, false));
        assert_eq!(st.record_triage_signal("acct1", "c1", "see_full", t).unwrap(), (2, false));
        assert_eq!(st.record_triage_signal("acct1", "c1", "see_full", t).unwrap(), (3, true));
        assert_eq!(st.record_triage_signal("acct1", "c1", "see_full", t).unwrap(), (4, false));
    }

    /// "Always move this sender" comes before what was learned of one kind of their mail, and before what
    /// was agreed to of it earlier.
    #[test]
    fn what_the_person_says_of_a_sender_wins() {
        let (_d, mut st) = store("said");
        mail(&mut st, "c1", "e1", "ann", "People", true);
        let t = now();
        let rule = |source: &str, at_ms| SenderRule { account: "acct1".into(), sender: "ann@example.com".into(), shape: "invoice #".into(), job: Some(AplosJob::Record), bucket: Some(SidebarBucket::ReceiptsRecords), section: None, treatment: None, source: source.into(), hits: 9, at_ms };
        let always = |st: &mut Store| st.file_triage(&TriageFile { keys: vec![inbox_api::Key::new("acct1", "c1")], to: TriagePlace { bucket: Some(SidebarBucket::Newsletters), section: None }, remember_sender: true }, t).unwrap();
        let goes = |st: &Store| st.sender_rule("acct1", "ann@example.com", "invoice #").unwrap().and_then(|r| r.bucket);
        for source in ["kind_memory", "accepted_offer"] {
            st.put_sender_rule(&rule(source, t - 1_000)).unwrap();
            assert_eq!(goes(&st), Some(SidebarBucket::ReceiptsRecords), "{source}");
            let filed = always(&mut st);
            assert_eq!(goes(&st), Some(SidebarBucket::Newsletters), "{source}");
            // Learned again since: still what they said.
            if source == "kind_memory" {
                st.put_sender_rule(&rule(source, t + 1_000)).unwrap();
                assert_eq!(goes(&st), Some(SidebarBucket::Newsletters));
            }
            // Taken back, what was there counts again.
            st.take_back_triage(&filed.back, t).unwrap();
            assert_eq!(goes(&st), Some(SidebarBucket::ReceiptsRecords), "{source}");
        }
        // How it's shown says nothing of where it goes.
        st.put_sender_rule(&rule("kind_memory", t)).unwrap();
        st.put_sender_rule(&SenderRule { shape: String::new(), job: None, bucket: None, treatment: Some(Treatment::Full), ..rule("user", t) }).unwrap();
        assert_eq!(goes(&st), Some(SidebarBucket::ReceiptsRecords));
    }

    /// The person answered from their second address: the rule is still for whoever wrote to them.
    #[test]
    fn a_rule_is_never_for_the_persons_own_other_address() {
        let (_d, mut st) = store("alias");
        mail(&mut st, "c1", "e1", "ann", "People", true);
        mail(&mut st, "c1", "e2", "me.too", "People", true);
        st.db.execute_batch("UPDATE accounts SET kind='google' WHERE id='acct1'; PRAGMA foreign_keys=OFF; INSERT INTO send_as VALUES('acct1','Me.Too@example.com','Me',0,1); PRAGMA foreign_keys=ON;").unwrap();
        assert!(st.own_addresses("acct1").unwrap().iter().any(|o| o.eq_ignore_ascii_case("me.too@example.com")));
        let filed = st.file_triage(&TriageFile { keys: vec![inbox_api::Key::new("acct1", "c1")], to: TriagePlace { bucket: Some(SidebarBucket::Newsletters), section: None }, remember_sender: true }, now()).unwrap();
        assert_eq!(filed.back.rule.map(|r| r.sender).as_deref(), Some("ann@example.com"));
        assert!(st.sender_rule("acct1", "me.too@example.com", "").unwrap().is_none());
    }

    /// A build from before Apple Intelligence reads these settings too, after going back to it.
    #[test]
    fn an_older_build_keeps_the_settings_when_apple_intelligence_was_chosen() {
        let (_d, mut st) = store("apple-kept");
        st.set_ai_key_source(AiProviderId::Gemini, Some("0b6c3f8e-3c4f-4c41-9d0a-6a4e0f1b2c3d".into()), KeySource::Keychain, 1).unwrap();
        let ollama = AiConfigPatch { provider: Some(AiProviderId::Ollama), triage_model: Some("qwen2.5:7b".into()), custom_base_url: Some("https://ollama.example.com".into()), ..AiConfigPatch::default() };
        st.patch_ai_config(&ollama, 2).unwrap();
        let apple = AiConfigPatch { provider: Some(AiProviderId::AppleIntelligence), auto_triage: Some(true), set_account_enabled: Some(("private".into(), false)), ..AiConfigPatch::default() };
        let chosen = st.patch_ai_config(&apple, 3).unwrap();
        assert_eq!(chosen.provider, AiProviderId::AppleIntelligence);
        assert_eq!(st.ai_config().unwrap(), chosen, "read back as chosen");
        let kept: serde_json::Value = serde_json::from_str(&st.db.query_row("SELECT config_json FROM ai_provider_config", [], |r| r.get::<_, String>(0)).unwrap()).unwrap();
        // Only names every earlier build knows, no address, and the rest as it was.
        assert_eq!((kept["provider"].as_str(), kept["triage_model"].as_str(), kept["chat_model"].as_str()), (Some("ollama"), Some(APPLE_MODEL), Some(APPLE_MODEL)));
        assert!(kept["custom_base_url"].is_null());
        assert_eq!(kept["disabled_accounts"], serde_json::json!(["private"]));
        assert_eq!(kept["keys"]["gemini"]["source"], "keychain");
        // That build changes something: it writes the name down as Ollama's own model too, and may turn
        // sorting on. (By hand here; the engine puts sorting right as it starts.)
        let mut theirs: StoredAiConfig = serde_json::from_value(kept.clone()).unwrap();
        theirs.apply(&AiConfigPatch { daily_token_cap: Some(91_000), ..AiConfigPatch::default() });
        theirs.provider_models.insert("ollama".into(), StoredProviderModels { triage_model: APPLE_MODEL.into(), chat_model: APPLE_MODEL.into(), own_server: false });
        st.db.execute("UPDATE ai_provider_config SET config_json=?1 WHERE id=?2", params![serde_json::to_string(&theirs).unwrap(), AI_CONFIG_ROW_ID]).unwrap();
        let again = st.ai_config().unwrap();
        assert_eq!((again.provider, again.daily_token_cap), (AiProviderId::AppleIntelligence, 91_000));
        // Ollama itself, chosen after that, has its own model again and not that name.
        let back = st.patch_ai_config(&AiConfigPatch { provider: Some(AiProviderId::Ollama), ..AiConfigPatch::default() }, 4).unwrap();
        assert_eq!((back.provider, back.triage_model.as_str()), (AiProviderId::Ollama, "qwen2.5:7b"));
        assert_eq!(st.ai_config().unwrap().provider, AiProviderId::Ollama);
        assert_eq!(AiProviderId::Ollama.normalize_model(APPLE_MODEL, false), AiProviderId::Ollama.default_triage_model());
    }

    #[test]
    fn spend_config_queue_and_chat() {
        let (_d, mut st) = store("ledger");
        let t = now();
        assert!(st.reserve_ai_tokens(t, "background", 100, 150).unwrap());
        assert!(!st.reserve_ai_tokens(t, "background", 100, 150).unwrap(), "past the cap");
        st.settle_ai_tokens(t, "background", "gemini", "flash", 100, 30, 10, 5).unwrap();
        assert_eq!(st.ai_tokens_today(t).unwrap(), 40);
        // Apple Intelligence is free: it uses up nothing, and nothing stops it.
        st.settle_ai_tokens(t, "background", "apple_intelligence", "apple-on-device", 0, 9_000, 500, 0).unwrap();
        assert_eq!(st.ai_tokens_today(t).unwrap(), 40);
        assert!(st.reserve_ai_tokens(t, "background", 100, 150).unwrap());
        st.settle_ai_tokens(t, "background", "apple_intelligence", "apple-on-device", 100, 9_000, 500, 0).unwrap();
        assert_eq!(StoredAiConfig { provider: AiProviderId::AppleIntelligence, ..StoredAiConfig::default() }.cap_today(), u64::MAX);
        let c = st.patch_ai_config(&AiConfigPatch { provider: Some(AiProviderId::Anthropic), daily_token_cap: Some(9), ..AiConfigPatch::default() }, t).unwrap();
        assert_eq!((c.triage_model.as_str(), c.daily_token_cap), (AiProviderId::Anthropic.default_triage_model(), 9));
        let c = st.set_ai_key_source(AiProviderId::Anthropic, Some("0b6c3f8e-3c4f-4c41-9d0a-6a4e0f1b2c3d".into()), KeySource::Keychain, t).unwrap();
        assert_eq!(c.view(40).key_source, KeySource::Keychain);
        assert_eq!(st.ai_config().unwrap(), c);
        st.enqueue_triage(&[("acct1".into(), "c2".into()), ("acct1".into(), "c1".into())], 2, "backfill", t).unwrap();
        st.enqueue_triage(&[("acct1".into(), "c1".into())], 0, "visible", t).unwrap();
        let next = st.next_triage_batch(5, t).unwrap();
        assert_eq!(next.iter().map(|q| (q.conversation.as_str(), q.priority)).collect::<Vec<_>>(), [("c1", 0), ("c2", 2)]);
        st.dequeue_triage(&[("acct1".into(), "c1".into())]).unwrap();
        assert_eq!(st.triage_counts().unwrap().0, 1);
        let session = st.create_chat_session("s1", "Tokyo trip", &AiChatScope::AllMail, t).unwrap();
        let mut m = AiChatMessage { id: "m1".into(), session_id: session.id.clone(), role: AiChatRole::User, text: "When do I fly?".into(), created_ms: t, ..AiChatMessage::default() };
        st.put_chat_message(&m).unwrap();
        m.id = "m2".into();
        m.role = AiChatRole::Assistant;
        m.status = AiChatMessageStatus::Streaming;
        m.text = "Friday [1]".into();
        st.put_chat_message(&m).unwrap();
        assert_eq!(st.settle_stale_chat_messages().unwrap(), 1);
        let msgs = st.chat_messages("s1").unwrap();
        assert_eq!(msgs.iter().map(|m| (m.id.as_str(), m.status)).collect::<Vec<_>>(), [("m1", AiChatMessageStatus::Done), ("m2", AiChatMessageStatus::Cancelled)]);
        assert_eq!(st.chat_sessions(10).unwrap()[0].message_count, 2);
        assert!(st.delete_chat_session("s1").unwrap());
        assert!(st.chat_messages("s1").unwrap().is_empty());
    }

    #[test]
    fn choosing_no_ai_keeps_what_was_set_up_for_when_one_is_chosen_again() {
        let mut cfg = StoredAiConfig::default();
        cfg.apply(&AiConfigPatch { provider: Some(AiProviderId::Anthropic), chat_model: Some("claude-opus-4-1".into()), auto_triage: Some(true), ..AiConfigPatch::default() });
        cfg.apply(&AiConfigPatch { off: Some(true), ..AiConfigPatch::default() });
        assert!(cfg.off && !cfg.auto_triage, "nothing is sorted by an AI that is off");
        assert_eq!((cfg.provider, cfg.chat_model.as_str()), (AiProviderId::Anthropic, "claude-opus-4-1"));
        // Something else changed meanwhile doesn't turn it on.
        cfg.apply(&AiConfigPatch { personal_context: Some("I row.".into()), ..AiConfigPatch::default() });
        assert!(cfg.off);
        // Kept as written; and settings saved before it was a choice read as on.
        let kept = serde_json::to_string(&cfg).expect("json");
        assert!(serde_json::from_str::<StoredAiConfig>(&kept).expect("read").off);
        let before = kept.replace(",\"off\":true", "");
        assert!(before != kept && !serde_json::from_str::<StoredAiConfig>(&before).expect("read").off);
        // Chosen again, the same one too: on, and still not sorting by itself.
        cfg.apply(&AiConfigPatch { provider: Some(AiProviderId::Anthropic), ..AiConfigPatch::default() });
        assert!(!cfg.off && !cfg.auto_triage);
        assert_eq!(cfg.chat_model, "claude-opus-4-1");
    }

    /// Settings nobody would choose here (an agent's, an earlier version's) are kept as they are by
    /// this version, and an earlier one still reads what this one writes: "No AI" is a field it
    /// doesn't know, so there the AI answers again when asked, and still doesn't sort by itself.
    #[test]
    fn unusual_ai_settings_go_through_this_version_and_back() {
        /// `StoredAiConfig` as versions before "No AI" have it.
        #[derive(serde::Deserialize)]
        struct Before {
            provider: AiProviderId,
            triage_model: String,
            chat_model: String,
            custom_base_url: Option<String>,
            auto_triage: bool,
            daily_token_cap: u64,
            keys: std::collections::BTreeMap<String, StoredKey>,
            #[serde(default)]
            personal_context: String,
            #[serde(default)]
            disabled_accounts: BTreeSet<String>,
        }
        let kept = r#"{"provider":"open_ai","triage_model":"a-model-nobody-knows","chat_model":"","triage_reasoning":"high","chat_reasoning":"off","custom_base_url":"http://10.0.0.7:9/v1","auto_triage":true,"daily_token_cap":1,"keys":{"open_ai":{"handle":"h","source":"keychain"},"a_provider_from_later":{"handle":null,"source":"none"}},"personal_context":"Ünïcödé — „ok“","catchup_scope":"everything","disabled_accounts":["gone-account","work"]}"#;
        let read: StoredAiConfig = serde_json::from_str(kept).expect("read");
        let same = |a: &str, b: &str| serde_json::from_str::<serde_json::Value>(a).expect("a") == serde_json::from_str::<serde_json::Value>(b).expect("b");
        assert!(same(&serde_json::to_string(&read).expect("written"), kept), "reading and keeping it changes nothing");
        assert!(!read.off && read.auto_triage, "an AI that is on stays on");

        let mut off = read.clone();
        off.apply(&AiConfigPatch { off: Some(true), ..AiConfigPatch::default() });
        let back: Before = serde_json::from_str(&serde_json::to_string(&off).expect("written")).expect("an earlier version reads it");
        assert!(!back.auto_triage);
        assert_eq!((back.provider, back.triage_model.as_str(), back.daily_token_cap), (AiProviderId::OpenAi, "a-model-nobody-knows", 1));
        assert_eq!((back.custom_base_url, back.keys, back.personal_context, back.disabled_accounts), (read.custom_base_url, read.keys, read.personal_context, read.disabled_accounts));
        assert!(back.chat_model.is_empty() || back.chat_model == AiProviderId::OpenAi.default_chat_model());
    }

    #[test]
    fn ai_config_per_provider_memory_base_url_reset_and_slash_trim() {
        let mut cfg = StoredAiConfig::default();
        assert_eq!(cfg.provider, AiProviderId::Gemini);

        // Customize Gemini models + custom URL with trailing slashes.
        cfg.apply(&AiConfigPatch {
            triage_model: Some(" gemini-2.5-flash-lite ".into()),
            chat_model: Some("gemini-2.5-pro".into()),
            custom_base_url: Some(" https://proxy.example.com/v1/// ".into()),
            ..AiConfigPatch::default()
        });
        assert_eq!(cfg.triage_model, "gemini-2.5-flash-lite");
        assert_eq!(cfg.chat_model, "gemini-2.5-pro");
        assert_eq!(cfg.custom_base_url.as_deref(), Some("https://proxy.example.com/v1"));

        // Switch to Ollama with its own custom URL: Gemini's custom models are saved.
        cfg.apply(&AiConfigPatch {
            provider: Some(AiProviderId::Ollama),
            custom_base_url: Some("http://localhost:11434/".into()),
            ..AiConfigPatch::default()
        });
        assert_eq!(cfg.provider, AiProviderId::Ollama);
        assert_eq!(cfg.triage_model, AiProviderId::Ollama.default_triage_model());
        assert_eq!(cfg.custom_base_url.as_deref(), Some("http://localhost:11434"));

        // Switch to Anthropic WITHOUT custom_base_url: Ollama's custom URL MUST be cleared.
        cfg.apply(&AiConfigPatch {
            provider: Some(AiProviderId::Anthropic),
            triage_model: Some("claude-haiku-4-5".into()),
            chat_model: Some("claude-opus-4-1".into()),
            ..AiConfigPatch::default()
        });
        assert_eq!(cfg.provider, AiProviderId::Anthropic);
        assert_eq!(cfg.custom_base_url, None, "custom_base_url must clear on provider switch");
        assert_eq!(cfg.chat_model, "claude-opus-4-1");

        // Switch back to Gemini: remembered custom Gemini triage model is restored!
        cfg.apply(&AiConfigPatch { provider: Some(AiProviderId::Gemini), ..AiConfigPatch::default() });
        assert_eq!(cfg.provider, AiProviderId::Gemini);
        assert_eq!(cfg.triage_model, "gemini-2.5-flash-lite");
        assert_eq!(cfg.chat_model, "gemini-2.5-pro");
        assert_eq!(cfg.custom_base_url, None);

        // Switch back to Anthropic: remembered custom Anthropic chat model is restored!
        cfg.apply(&AiConfigPatch { provider: Some(AiProviderId::Anthropic), ..AiConfigPatch::default() });
        assert_eq!(cfg.chat_model, "claude-opus-4-1");

        // Cross-provider model passed in patch is normalized to active provider default.
        cfg.apply(&AiConfigPatch {
            triage_model: Some("gemini-2.5-flash".into()),
            chat_model: Some("gpt-5".into()),
            ..AiConfigPatch::default()
        });
        assert_eq!(cfg.triage_model, AiProviderId::Anthropic.default_triage_model());
        assert_eq!(cfg.chat_model, AiProviderId::Anthropic.default_chat_model());

        // Reasoning level patches persist and expose cleanly in AiConfigView, while older JSON defaults to Auto.
        assert_eq!(cfg.triage_reasoning, ReasoningLevel::Auto);
        assert_eq!(cfg.chat_reasoning, ReasoningLevel::Auto);
        cfg.apply(&AiConfigPatch {
            triage_reasoning: Some(ReasoningLevel::Low),
            chat_reasoning: Some(ReasoningLevel::High),
            ..AiConfigPatch::default()
        });
        assert_eq!(cfg.triage_reasoning, ReasoningLevel::Low);
        assert_eq!(cfg.chat_reasoning, ReasoningLevel::High);
        let view = cfg.view(0);
        assert_eq!(view.triage_reasoning, ReasoningLevel::Low);
        assert_eq!(view.chat_reasoning, ReasoningLevel::High);

        let legacy: StoredAiConfig = serde_json::from_str(
            r#"{"provider":"gemini","triage_model":"gemini-2.5-flash","chat_model":"gemini-2.5-pro","custom_base_url":null,"auto_triage":true,"daily_token_cap":150000,"keys":{}}"#,
        )
        .expect("legacy stored ai config deserializes");
        assert_eq!(legacy.triage_reasoning, ReasoningLevel::Auto);
        assert_eq!(legacy.chat_reasoning, ReasoningLevel::Auto);

    }

    #[test]
    fn a_starting_model_that_is_gone_is_replaced_when_the_settings_are_read() {
        let (_d, mut st) = store("retired-defaults");
        let read = |st: &mut Store, json: &str| {
            st.db.execute("INSERT OR REPLACE INTO ai_provider_config(id,config_json,updated_ms) VALUES(?1,?2,0)", params![AI_CONFIG_ROW_ID, json]).unwrap();
            st.ai_config().unwrap()
        };
        // As the app before this one kept them, for somebody who only saved a key and tried two companies.
        let old = r#"{"provider":"open_ai","triage_model":"gpt-5-mini","chat_model":"gpt-5","custom_base_url":null,"auto_triage":true,"daily_token_cap":150000,"keys":{},
            "provider_models":{"open_ai":{"triage_model":"gpt-5-mini","chat_model":"gpt-5"},"anthropic":{"triage_model":"claude-haiku-4-5","chat_model":"claude-sonnet-4-5"},
            "gemini":{"triage_model":"gemini-2.5-flash","chat_model":"gemini-2.5-pro"},"open_router":{"triage_model":"google/gemini-2.5-flash","chat_model":"anthropic/claude-sonnet-4.5"}}}"#;
        let c = read(&mut st, old);
        assert_eq!((c.triage_model.as_str(), c.chat_model.as_str(), c.auto_triage), ("gpt-6-luna", "gpt-6.2-sol", true));
        let models = |c: &StoredAiConfig, p: AiProviderId| c.provider_models.get(p.slug()).map(|m| (m.triage_model.clone(), m.chat_model.clone())).unwrap();
        let pair = |a: &str, b: &str| (a.to_owned(), b.to_owned());
        assert_eq!(models(&c, AiProviderId::OpenAi), pair("gpt-6-luna", "gpt-6.2-sol"));
        assert_eq!(models(&c, AiProviderId::Anthropic), pair("claude-haiku-4-5", "claude-sonnet-5-6"), "Haiku 4.5 still works");
        assert_eq!(models(&c, AiProviderId::Gemini), pair("gemini-3.5-flash-lite", "gemini-4-hydrogen"));
        assert_eq!(models(&c, AiProviderId::OpenRouter), pair("google/gemini-3.5-flash-lite", "anthropic/claude-sonnet-4.5"), "still Google's; OpenRouter still has Sonnet 4.5");
        // The next change keeps the new names, and what it answers is what is read again.
        let c = st.patch_ai_config(&AiConfigPatch { provider: Some(AiProviderId::Anthropic), ..AiConfigPatch::default() }, 1).unwrap();
        assert_eq!((c.triage_model.as_str(), c.chat_model.as_str()), ("claude-haiku-4-5", "claude-sonnet-5-6"));
        assert_eq!(st.ai_config().unwrap(), c);
        let c = st.patch_ai_config(&AiConfigPatch { chat_model: Some("claude-sonnet-4-5".into()), ..AiConfigPatch::default() }, 2).unwrap();
        assert_eq!((c.chat_model.as_str(), st.ai_config().unwrap()), ("claude-sonnet-5-6", c.clone()));

        // Any other choice stays, a retired one too.
        let picked = r#"{"provider":"anthropic","triage_model":"claude-haiku-4-5","chat_model":"claude-opus-4-1","custom_base_url":null,"auto_triage":true,"daily_token_cap":150000,"keys":{}}"#;
        let c = read(&mut st, picked);
        assert_eq!((c.triage_model.as_str(), c.chat_model.as_str()), ("claude-haiku-4-5", "claude-opus-4-1"));
        // So do the names on a server of one's own, though not those remembered for other companies.
        let c = read(&mut st, &old.replace(r#""custom_base_url":null"#, r#""custom_base_url":"https://proxy.example.com/v1""#));
        assert_eq!((c.triage_model.as_str(), c.chat_model.as_str()), ("gpt-5-mini", "gpt-5"));
        assert_eq!(models(&c, AiProviderId::OpenAi), pair("gpt-5-mini", "gpt-5"));
        assert_eq!(models(&c, AiProviderId::Gemini), pair("gemini-3.5-flash-lite", "gemini-4-hydrogen"));
        // Trying another company forgets the address, not the names used there.
        let to = |provider| AiConfigPatch { provider: Some(provider), ..AiConfigPatch::default() };
        let c = st.patch_ai_config(&to(AiProviderId::Gemini), 3).unwrap();
        assert_eq!((c.custom_base_url.as_deref(), models(&c, AiProviderId::OpenAi)), (None, pair("gpt-5-mini", "gpt-5")));
        st.patch_ai_config(&to(AiProviderId::OpenAi), 4).unwrap();
        let c = st.ai_config().unwrap();
        assert_eq!((c.triage_model.as_str(), c.chat_model.as_str()), ("gpt-5-mini", "gpt-5"));
        // Picking a model, or taking the address out, ends that.
        let picked = st.patch_ai_config(&AiConfigPatch { chat_model: Some("gpt-6.1-terra".into()), ..AiConfigPatch::default() }, 5).unwrap();
        assert_eq!((picked.triage_model.as_str(), picked.chat_model.as_str()), ("gpt-6-luna", "gpt-6.1-terra"));
        read(&mut st, &old.replace(r#""custom_base_url":null"#, r#""custom_base_url":"https://proxy.example.com/v1""#));
        let c = st.patch_ai_config(&AiConfigPatch { clear_custom_base_url: true, ..AiConfigPatch::default() }, 6).unwrap();
        assert_eq!((c.triage_model.as_str(), c.chat_model.as_str()), ("gpt-6-luna", "gpt-6.2-sol"));
    }

    #[test]
    fn v1_mark_stale_then_identical_put_restores_ready_without_bumping_rev() {
        let (_d, mut st) = store("v1-stale");
        mail(&mut st, "c1", "e1", "ann", "People", true);
        let t = now();
        let r = rec("c1", AplosJob::Ask);
        let TriageCommit::Written { rev } = st.put_thread_triage(&r, None, t).unwrap() else {
            panic!("expected Written");
        };
        let hist_before: i64 = st.db.query_row("SELECT count(*) FROM thread_triage_history", [], |row| row.get(0)).unwrap();

        assert_eq!(st.mark_triage_stale(&[("acct1".into(), "c1".into())], t + 100).unwrap(), 1);
        assert_eq!(st.triage_record("acct1", "c1").unwrap().unwrap().0.state, TriageState::Stale);

        // Re-putting identical content must restore state='ready' without bumping rev or duplicating history.
        let commit = st.put_thread_triage(&r, Some(rev), t + 200).unwrap();
        assert_eq!(commit, TriageCommit::Unchanged { rev });
        let (after, after_rev) = st.triage_record("acct1", "c1").unwrap().unwrap();
        assert_eq!(after.state, TriageState::Ready);
        assert_eq!(after_rev, rev);
        let hist_after: i64 = st.db.query_row("SELECT count(*) FROM thread_triage_history", [], |row| row.get(0)).unwrap();
        assert_eq!(hist_after, hist_before);
    }

    #[test]
    fn v3_forced_enqueue_upgrades_same_priority_and_clears_backoff() {
        let (_d, mut st) = store("v3-forced");
        let t = now();
        st.enqueue_triage(&[("acct1".into(), "c1".into())], 0, "visible", t).unwrap();
        st.defer_triage("acct1", "c1", t + 60_000).unwrap();

        assert_eq!(st.next_triage_due_ms().unwrap(), Some(t + 60_000));
        assert_eq!(st.triage_ready_count(t + 1_000).unwrap(), 0);
        assert!(st.next_triage_batch(10, t + 1_000).unwrap().is_empty());

        // Forced re-enqueue at the SAME priority 0 must upgrade reason='forced' and reset not_before_ms & attempts.
        st.enqueue_triage(&[("acct1".into(), "c1".into())], 0, "forced", t + 1_000).unwrap();
        assert_eq!(st.next_triage_due_ms().unwrap(), Some(0));
        assert_eq!(st.triage_ready_count(t + 1_000).unwrap(), 1);
        let batch = st.next_triage_batch(10, t + 1_000).unwrap();
        assert_eq!(batch.len(), 1);
        assert_eq!(batch[0].priority, 0);
        assert_eq!(batch[0].reason, "forced");
        assert_eq!(batch[0].attempts, 0);
    }

    #[test]
    fn asking_takes_over_a_background_queue_reason_but_not_the_reverse() {
        let (_d, mut st) = store("asked-reason");
        let t = now();
        let key = [("acct1".to_owned(), "c1".to_owned())];
        let reason = |st: &Store| st.next_triage_batch(10, t + 1_000).unwrap()[0].reason.clone();
        st.enqueue_triage(&key, 0, "visible", t).unwrap();
        st.enqueue_triage(&key, 0, "catchup", t).unwrap();
        assert_eq!(reason(&st), "catchup");
        st.enqueue_triage(&key, 0, "visible", t).unwrap();
        assert_eq!(reason(&st), "catchup");
        st.enqueue_triage(&key, 0, "forced", t).unwrap();
        st.enqueue_triage(&key, 0, "catchup", t).unwrap();
        assert_eq!(reason(&st), "forced");
    }

    #[test]
    fn only_this_devices_own_older_decisions_are_outdated() {
        let (_d, mut st) = store("outdated-rules");
        let t = now();
        for (c, e) in [("c-old", "e1"), ("c-new", "e2"), ("c-model", "e3"), ("c-user", "e4"), ("c-injected", "e5")] {
            mail(&mut st, c, e, "ann", "People", true);
            let mut r = rec(c, AplosJob::Update);
            r.model = None;
            r.state = TriageState::Ready;
            r.decided_by = DecidedBy::Heuristic;
            r.prompt_version = 1;
            match c {
                "c-new" => r.prompt_version = 2,
                "c-model" => (r.model, r.decided_by) = (Some("m".into()), DecidedBy::Decisions),
                "c-user" => r.decided_by = DecidedBy::User,
                "c-injected" => r.prompt_injection_suspected = true,
                _ => {}
            }
            st.put_thread_triage(&r, None, t).unwrap();
        }
        let due = |st: &Store, limit| st.outdated_triage_targets(2, TriageCatchupScope::default(), &BTreeSet::new(), t, limit).unwrap();
        assert_eq!(due(&st, 200), [("acct1".to_owned(), "c-old".to_owned())]);
        assert!(due(&st, 0).is_empty());
        assert_eq!(st.triage_record("acct1", "c-old").unwrap().unwrap().0.state, TriageState::Ready, "it keeps its place meanwhile");
    }

    #[test]
    fn mark_local_triage_stale_only_touches_on_device_decisions() {
        let (_d, mut st) = store("local-stale");
        let t = now();
        for (c, e) in [("c-local", "e1"), ("c-model", "e2"), ("c-ready", "e3"), ("c-injected", "e4")] {
            mail(&mut st, c, e, "ann", "People", true);
            let mut r = rec(c, AplosJob::Ask);
            r.model = None;
            r.state = TriageState::Seeded;
            match c {
                "c-model" => r.model = Some("m".into()),
                "c-ready" => r.state = TriageState::Ready,
                "c-injected" => r.prompt_injection_suspected = true,
                _ => {}
            }
            st.put_thread_triage(&r, None, t).unwrap();
        }
        assert_eq!(st.mark_local_triage_stale(t + 1).unwrap(), 1);
        assert_eq!(st.triage_record("acct1", "c-local").unwrap().unwrap().0.state, TriageState::Stale);
    }

    #[test]
    fn triage_coverage_and_inbox_targets_handle_catchup_retriage_and_failed() {
        let (_d, mut st) = store("coverage");
        let t = now();

        assert!(st.has_only_synthetic_accounts().unwrap());
        assert!(st.is_synthetic_account("acct1").unwrap());
        assert!(!st.is_synthetic_account("missing").unwrap());
        assert_eq!(st.next_triage_due_ms().unwrap(), None);

        // 4 inbox conversations + 1 archived (non-inbox) conversation.
        mail(&mut st, "c-ready", "e1", "ann", "People", true);
        mail(&mut st, "c-stale", "e2", "bob", "People", true);
        mail(&mut st, "c-failed", "e3", "carol", "People", true);
        mail(&mut st, "c-new", "e4", "dave", "People", true);
        mail(&mut st, "c-archived", "e5", "eve", "People", false);

        st.put_thread_triage(&rec("c-ready", AplosJob::Ask), None, t).unwrap();
        st.put_thread_triage(&rec("c-stale", AplosJob::Update), None, t).unwrap();
        st.mark_triage_stale(&[("acct1".into(), "c-stale".into())], t + 1).unwrap();
        let mut failed_rec = rec("c-failed", AplosJob::Other);
        failed_rec.state = TriageState::Failed;
        st.put_thread_triage(&failed_rec, None, t).unwrap();

        st.enqueue_triage(&[("acct1".into(), "c-new".into())], 1, "arrival", t).unwrap();

        let cov = st.triage_coverage().unwrap();
        assert_eq!(cov, TriageCoverage { total: 4, triaged: 1, untriaged: 3, failed: 1, pending: 1 });

        let catchup = st.inbox_triage_targets(TriageRunMode::CatchUp, None).unwrap();
        let catchup_ids: Vec<&str> = catchup.iter().map(|(_, id)| id.as_str()).collect();
        assert_eq!(catchup_ids.len(), 3);
        assert!(catchup_ids.contains(&"c-stale"));
        assert!(catchup_ids.contains(&"c-failed"));
        assert!(catchup_ids.contains(&"c-new"));
        assert!(!catchup_ids.contains(&"c-ready"));
        assert!(!catchup_ids.contains(&"c-archived"));

        let retriage = st.inbox_triage_targets(TriageRunMode::RetriageAll, None).unwrap();
        let retriage_ids: Vec<&str> = retriage.iter().map(|(_, id)| id.as_str()).collect();
        assert_eq!(retriage_ids.len(), 4);
        assert!(retriage_ids.contains(&"c-ready"));
        assert!(!retriage_ids.contains(&"c-archived"));

        let limited = st.inbox_triage_targets(TriageRunMode::RetriageAll, Some(2)).unwrap();
        assert_eq!(limited.len(), 2);
        assert!(st.inbox_triage_targets(TriageRunMode::RetriageAll, Some(0)).unwrap().is_empty());
    }

    /// `messages` made-up messages in 5/8 as many conversations, spread evenly over five years: a
    /// mailbox of mostly old mail, a quarter of it in the inbox and all but one in eleven sorted.
    fn settled(st: &Store, messages: i64, t: i64) {
        let all = "WITH RECURSIVE n(i) AS (SELECT 0 UNION ALL SELECT i+1 FROM n WHERE i+1<?1)";
        let run = |sql: &str, p: &[&dyn rusqlite::ToSql]| st.db.execute(&format!("{all} {sql}"), p).unwrap();
        let convs = messages * 5 / 8;
        let step = 5 * 365 * DAY_MS / convs;
        run("INSERT INTO conversations(a,id,title,last_ms,category,team) SELECT 'acct1','c'||i,'Subject',?2-i*?3,'People',0 FROM n WHERE true", &[&convs, &t, &step]);
        run("INSERT INTO entries(a,id,conversation,author,endpoint,date_ms,preview,unread,starred) SELECT 'acct1','e'||i,'c'||(i%?4),'Ann','ann@example.com',?2-(i%?4)*?3,'Hello',0,0 FROM n WHERE true", &[&messages, &t, &step, &convs]);
        run("INSERT INTO memberships(a,entry,box) SELECT 'acct1','e'||i,'acct1:all' FROM n WHERE true", &[&messages]);
        run("INSERT INTO memberships(a,entry,box) SELECT 'acct1','e'||i,'acct1:inbox' FROM n WHERE (i%?2)%4=0", &[&messages, &convs]);
        run("INSERT INTO thread_triage(a,conversation,rev,content_hash,job,bucket,treatment,state,decided_by,updated_ms) SELECT 'acct1','c'||i,i+1,'h','update','home','row',CASE WHEN i%11=10 THEN 'stale' ELSE 'ready' END,'facts',?2 FROM n WHERE true", &[&convs, &t]);
    }

    /// A statement's answer, the steps SQLite took for it, and its plan.
    fn ask(st: &Store, sql: &str, p: &[&dyn rusqlite::ToSql]) -> (Vec<Vec<rusqlite::types::Value>>, i32, String) {
        let mut q = st.db.prepare(sql).unwrap();
        let n = q.column_count();
        let rows = q.query_map(p, |r| (0..n).map(|i| r.get::<_, rusqlite::types::Value>(i)).collect()).unwrap().collect::<rusqlite::Result<_>>().unwrap();
        let steps = q.get_status(rusqlite::StatementStatus::VmStep);
        let plan: Vec<String> = st.db.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap().query_map(p, |r| r.get(3)).unwrap().collect::<rusqlite::Result<_>>().unwrap();
        (rows, steps, plan.join("\n"))
    }

    /// The search and the count over a settled mailbox, with the date floor and without it (as
    /// before): the same answers. Steps for the default scope: [search before, after, count before, after].
    fn floor_steps(name: &str, messages: i64) -> [i32; 4] {
        let (_d, mut st) = store(name);
        let t = now();
        settled(&st, messages, t);
        st.refresh_projection().unwrap();
        let floor = "\n      AND s.date >= min(?2,?3)";
        assert_eq!(LIVE_CONVS_SINCE_SLOT_CTE.replace(floor, ""), LIVE_CONVS_SLOT_CTE, "the floor is the only difference");
        let active = t - ACTIVE_INBOX_DAYS * DAY_MS;
        let mut out = [0; 4];
        for scope in TriageCatchupScope::ALL {
            let cutoff = scope.days().map_or(i64::MIN, |d| t - d * DAY_MS);
            let inbox = i64::from(scope == TriageCatchupScope::ActiveAnd14Days);
            let with_limit: &[&dyn rusqlite::ToSql] = &[&"[]", &cutoff, &active, &inbox, &200];
            for (at, sql, p) in [
                (0, st.inbox_triage_targets_sql(TriageRunMode::CatchUp).unwrap(), with_limit),
                (4, st.inbox_triage_targets_sql(TriageRunMode::RetriageAll).unwrap(), with_limit),
                (2, st.triage_coverage_sql().unwrap(), &with_limit[..4]),
            ] {
                let (rows, steps, plan) = ask(&st, &sql, p);
                let (rows_before, steps_before, plan_before) = ask(&st, &sql.replace(floor, ""), p);
                assert_eq!(rows, rows_before, "{scope:?}");
                assert!(!rows.is_empty());
                assert!(plan.contains("date>?"), "from the floor on, not all mail: {plan}");
                assert!(!plan_before.contains("date>?"), "{plan_before}");
                if scope == TriageCatchupScope::default() && at < 4 {
                    out[at] = steps_before;
                    out[at + 1] = steps;
                }
            }
        }
        println!("{messages} messages, default scope: search {} -> {} steps, count {} -> {}", out[0], out[1], out[2], out[3]);
        out
    }

    #[test]
    fn a_settled_mailbox_is_searched_and_counted_from_the_floor_on() {
        let [search_before, search, count_before, count] = floor_steps("floor", 4_000);
        // A sixtieth of the conversations is inside the 30 days. (Each of those is asked for a message that
        // is mail and still there, with the floor and without it: 17 and 14 times fewer steps, not 20.)
        assert!(search * 12 < search_before, "{search_before} -> {search}");
        assert!(count * 12 < count_before, "{count_before} -> {count}");
    }

    #[test]
    #[ignore = "100,000 messages, for the numbers: run with --ignored --nocapture"]
    fn a_large_settled_mailbox_is_searched_and_counted_from_the_floor_on() {
        floor_steps("floor-large", 100_000);
    }

    #[test]
    fn triage_hero_facts_batches_and_skips_prompt_injection() -> Result<()> {
        let dir = std::env::temp_dir().join(format!("aplos-hero-facts-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let st = Store::create(&dir, None, true)?;
        st.db.execute(
            "INSERT INTO accounts(id,name,kind,identity_name,endpoint,hue,filing,archivable) VALUES('a','A','imap','Me','me@home.test',0.0,'folders',1)",
            [],
        )?;
        assert!(st.triage_hero_facts(&[])?.is_empty());
        let ok_detail = r#"{"v":1,"summary":{"hero":{"kind":"total","total_kind":"invoice","amount":"$42.00"}}}"#;
        let bad_detail = r#"{"v":1,"summary":{"hero":{"kind":"total","total_kind":"invoice","amount":"$99.00"}}}"#;
        for (cid, inj, detail) in [("c1", 0i64, ok_detail), ("c2", 1, bad_detail), ("c3", 0, r#"{"v":1}"#)] {
            st.db.execute(
                "INSERT INTO thread_triage(a,conversation,rev,content_hash,job,bucket,treatment,state,decided_by,prompt_injection,detail_json,updated_ms)
                 VALUES('a',?1,1,'h','other','home','stay','settled','rules',?2,?3,1000)",
                params![cid, inj, detail],
            )?;
        }
        let got = st.triage_hero_facts(&[("a".into(), "c1".into()), ("a".into(), "c2".into()), ("a".into(), "c3".into()), ("a".into(), "missing".into())])?;
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].0, inbox_api::Key::new("a", "c1"));
        assert!(matches!(got[0].1, HeroFact::Total { ref amount, .. } if amount == "$42.00"));
        let _ = std::fs::remove_dir_all(&dir);
        Ok(())
    }
}
