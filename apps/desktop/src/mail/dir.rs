//! The directory as the engine projects it: accounts with their rights and sync state, their
//! mailboxes and the unread counts every navigator, switcher and badge reads.

use inbox_core::{LocalClock, MailScope};
use inbox_core::model::MailboxId;
use inbox_core::views::{BUCKET_EVERYTHING_ELSE, BUCKET_NEWSLETTERS, BUCKET_RECORDS};
use inbox_api::{Account, Authority, BoxInfo, Count, Delta, DirectoryPage, FailureKind, Fault, SidebarBucket, SyncState};

/// A mailbox's role, from the engine's role names.
///
/// Note: Aplos sidebar buckets (`BUCKET_RECORDS`, `BUCKET_NEWSLETTERS`, `BUCKET_EVERYTHING_ELSE`)
/// are resolved via [`is_bucket_scope`], [`bucket_of`], [`bucket_scope`], and [`bucket_counted`]
/// so Wave B3 compiles cleanly without editing exhaustive matches on `Role` in non-owned files
/// (`mail/mod.rs` / `mail/commands.rs`); Wave C can unify them into `Role::Bucket` if desired.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Role {
    Inbox,
    Archive,
    All,
    Trash,
    Sent,
    Drafts,
    Junk,
    Starred,
    Other,
}

impl Role {
    pub fn of(name: &str) -> Role {
        match name {
            "inbox" => Role::Inbox,
            "archive" => Role::Archive,
            "all" => Role::All,
            "trash" => Role::Trash,
            "sent" => Role::Sent,
            "drafts" => Role::Drafts,
            "junk" => Role::Junk,
            "flagged" => Role::Starred,
            _ => Role::Other,
        }
    }

    /// Whether the navigator shows the mailbox's unread count (the inbox and custom folders;
    /// archives, the trash and the like stay quiet).
    pub fn counted(self) -> bool {
        matches!(self, Role::Inbox | Role::Other)
    }
}

/// Whether `scope` is one of the three Aplos sidebar bucket scopes (`@bucket:records`,
/// `@bucket:newsletters`, `@bucket:everything_else`).
pub fn is_bucket_scope(scope: &MailScope) -> bool {
    matches!(scope, MailScope::Mailbox(id) if matches!(id.as_str(), BUCKET_RECORDS | BUCKET_NEWSLETTERS | BUCKET_EVERYTHING_ELSE))
}

/// Maps a `MailScope` to its Aplos [`SidebarBucket`] (None for non-bucket mailboxes/labels).
pub fn bucket_of(scope: &MailScope) -> Option<SidebarBucket> {
    match scope {
        MailScope::Mailbox(id) => match id.as_str() {
            BUCKET_RECORDS => Some(SidebarBucket::ReceiptsRecords),
            BUCKET_NEWSLETTERS => Some(SidebarBucket::Newsletters),
            BUCKET_EVERYTHING_ELSE => Some(SidebarBucket::EverythingElse),
            _ => None,
        },
        _ => None,
    }
}

/// Canonical `MailScope` for an Aplos [`SidebarBucket`].
pub fn bucket_scope(bucket: SidebarBucket) -> MailScope {
    match bucket {
        SidebarBucket::Home => MailScope::Inboxes,
        SidebarBucket::ReceiptsRecords => MailScope::Mailbox(MailboxId::new(BUCKET_RECORDS.to_owned())),
        SidebarBucket::Newsletters => MailScope::Mailbox(MailboxId::new(BUCKET_NEWSLETTERS.to_owned())),
        SidebarBucket::EverythingElse => MailScope::Mailbox(MailboxId::new(BUCKET_EVERYTHING_ELSE.to_owned())),
    }
}

/// Whether a sidebar bucket shows an unread count badge (`Home` shows `Needs you`, `Everything
/// Else` shows unread; `Receipts & Records` and `Newsletters` stay quiet).
pub fn bucket_counted(bucket: SidebarBucket) -> bool {
    matches!(bucket, SidebarBucket::Home | SidebarBucket::EverythingElse)
}

/// What the person may do to an account's mail from here.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Rights {
    pub read: bool,
    pub star: bool,
    pub archive: bool,
    pub trash: bool,
    /// Gmail labels can be added and removed.
    pub label: bool,
    /// Messages can move between IMAP folders.
    pub move_to: bool,
    /// A Google account that's read-only for now: the four actions are offered, and the first
    /// one asks to allow changes.
    pub upgrade: bool,
    /// Replying and writing are offered (`compose::can_account` isn't No).
    pub reply: bool,
}

impl Rights {
    pub const ALL: Rights = Rights { read: true, star: true, archive: true, trash: true, label: false, move_to: false, upgrade: false, reply: true };

    /// The demo's mail from its capabilities; an account of the person's own from what the
    /// engine can change on its server.
    pub fn of(a: &Account) -> Rights {
        if a.info.kind == "synthetic" {
            let ok = |x: Authority| x != Authority::Refused;
            return Rights { read: ok(a.rights.mark), star: ok(a.rights.star), archive: ok(a.rights.archive), trash: ok(a.rights.trash), label: false, move_to: false, upgrade: false, reply: true };
        }
        let w = &a.write_rights;
        let upgrade = w.upgrade && a.info.kind == "google";
        Rights {
            read: w.read || upgrade,
            star: w.star || upgrade,
            archive: w.archive.is_some() || upgrade,
            trash: w.trash.is_some() || upgrade,
            label: !w.labels.is_empty(),
            move_to: !w.folders.is_empty(),
            upgrade,
            reply: crate::compose::can_account(a) != crate::compose::Can::No,
        }
    }

    /// Nothing can be changed yet: the account is read-only here.
    pub fn read_only(self) -> bool {
        self.upgrade || !(self.read || self.star || self.archive || self.trash || self.label || self.move_to)
    }
}

/// Whether an account files mail in folders (IMAP, Microsoft, the demo's folder accounts) rather
/// than labels (Gmail): a conversation is in one folder, and the words are "folder" and "Move
/// to…", never "label".
pub fn folders(a: &Account) -> bool {
    a.info.filing != "labels" && a.info.kind != "google"
}

/// Where an account's sync stands, as the engine last reported it, with what the app saw.
#[derive(Clone, Debug, Default)]
pub struct Progress {
    /// Messages that arrived in the sync running now.
    pub added: usize,
    pub pages: usize,
    /// When the last sync finished cleanly, in the clock's milliseconds.
    pub synced_ms: Option<i64>,
    /// When the engine last confirmed the newest mail is in (a new-mail check), even while older
    /// mail is still downloading.
    pub checked_ms: Option<i64>,
    /// The engine's header repair: since when it has had mail to repair while reading it, and
    /// when it was last seen reading a batch (wall-clock ms).
    pub repair_since: Option<i64>,
    /// The download's pace as seen: when it was first seen at work, and how many messages were
    /// here then (for "about 2 hours left").
    pub pace_from: Option<(i64, usize)>,
    pub repair_seen: Option<i64>,
}

/// The header repair is worth a word only when it has been at work a while (a minute) and is
/// at work now (a batch within 30 s): a short repair, or one stalled offline, says nothing, and
/// it never shows a count.
/// How long the older mail has left to download, in seconds: what's left of the provider's count
/// at the pace seen over the last half minute and more, else at Google's per-account quota
/// (6,000 units a minute, a message read 20: 300 messages a minute). None where there's no
/// count to go by (IMAP) or nothing worth saying (under a minute). The engine is asked for
/// this (Account.backfill_eta_secs); until then the app works it out.
pub fn eta_secs(a: &Account, p: &Progress, now_ms: i64) -> Option<u64> {
    if !matches!(a.backfill, inbox_api::BackfillState::NotStarted | inbox_api::BackfillState::Partial) {
        return None;
    }
    // Never a time or a promise while the account can't connect (5W5: "about 8 hours left"
    // from a pace that had stopped): its trouble line says what's true instead.
    if a.trouble.is_some() || !matches!(a.sync, SyncState::Idle | SyncState::Syncing { .. }) || a.prefetch.path == inbox_api::NetworkPath::Offline {
        return None;
    }
    // The engine's own estimate (round 4: from the quota at first, measured after twenty
    // seconds); the app's reckoning only where it has none.
    if let Some(e) = &a.inventory.eta {
        return (e.seconds >= 60).then_some(e.seconds);
    }
    // IMAP has no quota-derived fallback: only its active stage knows its pace.
    if a.info.kind != "google" { return None }
    let all = a.inventory.of_about?;
    let left = all.saturating_sub(a.inventory.messages);
    let quota = 300.0 / 60.0;
    let seen = p.pace_from.and_then(|(t, n)| {
        let secs = (now_ms - t) as f64 / 1000.0;
        (secs >= 30.0 && a.inventory.messages > n).then(|| (a.inventory.messages - n) as f64 / secs)
    });
    let rate = seen.unwrap_or(quota).min(quota).max(0.1);
    let eta = (left as f64 / rate) as u64;
    (eta >= 60).then_some(eta)
}

/// "about 2 hours", "about 40 minutes", "about an hour".
pub fn eta_words(secs: u64) -> String {
    let m = (secs + 30) / 60;
    match m {
        0..=1 => "about a minute".to_owned(),
        2..=55 => format!("about {} minutes", ((m + 2) / 5 * 5).max(2)),
        56..=89 => "about an hour".to_owned(),
        _ => format!("about {} hours", (m + 30) / 60),
    }
}

/// The same, short, for the sidebar's foot: "about 2 h", "about 40 min".
pub fn eta_short(secs: u64) -> String {
    let m = (secs + 30) / 60;
    if m < 90 { format!("about {} min", ((m + 2) / 5 * 5).max(1)) } else { format!("about {} h", (m + 30) / 60) }
}

pub fn repairing(a: &Account, p: &Progress, now_ms: i64) -> bool {
    a.repair.pending > 0 && p.repair_since.is_some_and(|t| now_ms - t >= 60_000) && p.repair_seen.is_some_and(|t| now_ms - t <= 30_000)
}

/// A count with thousands grouped: "3,200".
pub fn grouped(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// The list's line while an account's first download runs: how many messages have come so far
/// (none yet: just that it's syncing).
pub fn syncing_so_far(name: &str, added: usize) -> String {
    match added {
        0 => format!("Syncing {name}…"),
        1 => format!("Syncing {name}, 1 message so far…"),
        n => format!("Syncing {name}, {n} messages so far…"),
    }
}

/// What the syncing lines call an account: its address while its name is still the one it had
/// before it was named by that address (Google's "Google" or "Google-2", another's local part),
/// so the line doesn't say "Syncing Google…" for the frames until the rename lands (O24).
pub fn line_name(a: &Account) -> &str {
    let name = a.info.name.as_str();
    let Some(address) = a.info.address.as_deref().filter(|x| x.contains('@')) else { return name };
    // "Google", "Google-2": the name the app gives a Google account before it knows the address.
    let numbered = |n: &str| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit());
    let google = a.info.kind == "google" && (name.eq_ignore_ascii_case("google") || name.split_once('-').is_some_and(|(g, n)| g.eq_ignore_ascii_case("google") && numbered(n)));
    let local = address.split_once('@').is_some_and(|(l, _)| l.eq_ignore_ascii_case(name));
    if google || local { address } else { name }
}

/// How long an account may fail to sync before an empty list says so: a try or two that fails is
/// put right by the next one, and nobody needs to hear of it.
const BEHIND_MS: i64 = 5 * 60_000;

/// What an empty list says of an account that synced before and doesn't now: what is wrong, and
/// that new mail may be waiting for it.
fn behind(name: &str, sign_in: bool, trouble: Option<&inbox_api::Trouble>, synced_ms: Option<i64>, clock: &LocalClock) -> Option<String> {
    use inbox_api::TroubleKind;
    if sign_in {
        return Some(format!("{name} needs to be signed in again before new mail comes in."));
    }
    let t = trouble?;
    if !matches!(t.kind, TroubleKind::Certificate | TroubleKind::Offline) && clock.now_ms - t.since_ms < BEHIND_MS {
        return None;
    }
    Some(match (t.kind, synced_ms) {
        (TroubleKind::Offline, _) => crate::words::OFFLINE_LINE.to_owned(),
        (TroubleKind::Certificate, _) => format!("{name}'s server isn't trusted, so new mail isn't coming in."),
        (_, Some(ms)) => crate::words::nothing_since(name, &clock.list_date(ms)),
        _ => crate::words::isnt_syncing(name),
    })
}

/// How much of an account's mailbox is here while its older mail downloads, in the engine's
/// own numbers: "3,200 of about 41,000 downloaded" (Gmail says how many it holds), "3,200
/// downloaded so far" (IMAP doesn't). None once it's whole, or before anything has come.
pub fn downloaded(a: &Account) -> Option<String> {
    if !matches!(a.backfill, inbox_api::BackfillState::NotStarted | inbox_api::BackfillState::Partial) {
        return None;
    }
    let inv = a.inventory;
    match inv.of_about {
        _ if inv.messages == 0 => None,
        Some(all) if all > inv.messages => Some(format!("{} of about {} downloaded", grouped(inv.messages), grouped(all))),
        Some(_) => None,
        None => Some(format!("{} downloaded so far", grouped(inv.messages))),
    }
}

/// Where an account stands with its server, for any part that speaks of it (the sidebar's foot,
/// the reader's "Not downloaded yet …" line): `Dir::reach`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reach {
    /// Syncing or idle: nothing to say.
    Ok,
    /// No network, or the server can't be reached.
    Offline,
    /// The sign-in lapsed: "Sign in again".
    SignIn,
    /// Paused at the server's request.
    Paused,
    /// Failing for another reason (it retries by itself).
    CantSync,
}

/// Whether a mailbox has all its mail here (the engine's BoxBackfill, read by name until the
/// engine re-exports the type).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Backfill {
    Complete,
    Pending,
    Unknown,
    /// The server won't open it.
    Refused,
}

/// The roles an account's folders have (server-named or assigned), by the step's names, and
/// its folders that could take one: (ID, name, role, suggested role).
pub fn role_name(r: Role) -> Option<&'static str> {
    Some(match r {
        Role::Sent => "sent",
        Role::Drafts => "drafts",
        Role::Archive => "archive",
        Role::Trash => "trash",
        Role::Junk => "junk",
        _ => return None,
    })
}

pub fn backfill(b: &BoxInfo) -> Backfill {
    if b.refused {
        return Backfill::Refused;
    }
    match format!("{:?}", b.backfill).as_str() {
        "Complete" => Backfill::Complete,
        "Pending" => Backfill::Pending,
        _ => Backfill::Unknown,
    }
}

#[derive(Clone, Debug, Default)]
pub struct Dir {
    pub revision: u64,
    /// Bumps only when row-visible account metadata (ids, names, addresses, hues, identities)
    /// changes, so list rows and virtual-row memos don't rebuild on count/sync/revision churn.
    pub row_meta_rev: u64,
    pub accounts: Vec<Account>,
    /// `show_trouble`'s.
    scene_trouble: Option<inbox_api::Trouble>,
    /// `show_refused`'s.
    scene_refused: bool,
    /// `show_addresses`'s.
    scene_addresses: Vec<String>,
    scene_no_from: Option<String>,
    /// `show_sent`'s.
    scene_sent: bool,
    /// `show_one`'s.
    scene_one: bool,
    scene_own: bool,
    /// `show_offline`'s.
    scene_offline: Option<i64>,
    /// Headless sidebar showcase override (`accounts_mode`, `signin_trouble`, `counts_mode`, `many_labels`).
    scene_sidebar: Option<SidebarShowcase>,
    pub boxes: Vec<BoxInfo>,
    /// The cross-account scopes (@inboxes, @starred, @drafts, @sent, @live, @junk, @trash) for
    /// the roles some account has, in sidebar order.
    pub unified: Vec<BoxInfo>,
    pub inbox: Count,
    pub starred: Count,
    /// The provider's own Inbox and Starred figures while an account's first pass runs.
    pub provider_inbox: Option<Count>,
    /// Needs you's count for every inbox, by its scope's id (DirectoryPage.needs_you).
    pub needs_you: Vec<(String, Count)>,
    pub provider_starred: Option<Count>,
    /// Per account, what the app saw of its syncs.
    pub progress: Vec<(String, Progress)>,
    /// A directory has arrived.
    pub ready: bool,
    /// A write failed because the disk is full (the engine's DirectoryPage.disk_full).
    pub disk_full: bool,
    /// What the last start's store repair leaves to say (DirectoryPage.repaired).
    pub repair: RepairSay,
    /// The store was seen damaged while running: quitting and reopening repairs it.
    pub damaged: bool,
    /// The directory couldn't be read from the store (the engine answered Storage): nothing
    /// about the accounts is known, so nothing says there are none (6B1). Reopening repairs it.
    pub unreadable: bool,
    /// Older mail downloads on a metered or Low Data Mode path anyway, this session
    /// (Command::DownloadAnyway).
    pub download_anyway: bool,
    /// The service leaves alone what got mail since the person looked (DirectoryPage.leaves_replies).
    pub leaves_replies: bool,
    /// This Mac's own network path, as the engine was told it (DirectoryPage.network): Offline
    /// only when the system says the network is gone, Unknown with no monitor.
    pub network: inbox_api::NetworkPath,
    /// The engine is repairing the store in this session; this page is its last good one.
    pub repairing: bool,
    /// The last sign-in to add an account failed while there was none (round 8).
    pub failed_sign_in: Option<inbox_api::FailedSignIn>,
}

/// Headless showcase fixture for sidebar redesign verification (1/3/8 accounts, counts 0/4/1,240,
/// many open labels, and sign-in-needed status). Never used in live profiles.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SidebarShowcase {
    pub account_count: usize,
    pub include_signin_problem: bool,
    pub counts_stress: bool,
    pub many_labels: bool,
}

/// What a repair of the mail store at the last start leaves to say, until DismissRepair.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum RepairSay {
    #[default]
    None,
    /// Only what Inbox can make again (indexes, search, list rows): nothing to say.
    Quiet,
    /// Mail couldn't all be read and is downloading again: one quiet line until it's here.
    Downloading,
    /// Something of the person's couldn't be read (a draft, a message waiting to send, a change
    /// not yet made on the server, an account's settings): one notice naming it, until dismissed.
    Lost(String),
}

impl Dir {
    /// A headless scene's: the first account is a person's own, and this is its trouble.
    pub fn show_trouble(&mut self, t: inbox_api::Trouble) {
        self.scene_trouble = Some(t);
        self.troubled();
    }
    /// A headless scene's: the first account alone, whatever the engine's next page has.
    pub fn show_one(&mut self) {
        self.scene_one = true;
        self.troubled();
    }
    /// A headless scene's: every account a person's own, and all well.
    pub fn show_own(&mut self) {
        self.scene_own = true;
        self.troubled();
    }
    /// A headless scene's: every account a person's own, last in step at `synced_ms`, and no network.
    pub fn show_offline(&mut self, synced_ms: i64) {
        self.scene_offline = Some(synced_ms);
        self.troubled();
    }
    /// A headless scene's: the server won't open the first of that account's own folders.
    pub fn show_refused(&mut self) {
        self.scene_refused = true;
        self.troubled();
    }
    /// A headless scene's: the first account has a Sent folder (the demo's accounts have none). Its id.
    pub fn show_sent(&mut self) -> Option<String> {
        self.scene_sent = true;
        self.troubled();
        self.boxes.iter().find(|b| b.role == "sent").map(|b| b.id.clone())
    }
    /// A headless scene's: configures realistic multi-account, count, label, and sign-in states
    /// for sidebar visual verification.
    pub fn show_sidebar_showcase(&mut self, cfg: SidebarShowcase) {
        self.scene_sidebar = Some(cfg);
        self.troubled();
        crate::parts::mark::set_marks(&self.accounts);
    }
    /// A headless scene's: the first account is an iCloud one, with these addresses, and its server
    /// refused the last message from `refused`.
    pub fn show_addresses(&mut self, all: Vec<String>, refused: Option<&str>) {
        self.scene_addresses = all;
        self.scene_no_from = refused.map(str::to_owned);
        self.troubled();
    }
    fn troubled(&mut self) {
        if let (Some(first), Some(a)) = (self.scene_addresses.first(), self.accounts.first_mut()) {
            a.info.kind = "imap".into();
            a.info.name = "iCloud".into();
            a.info.address = Some(first.clone());
            a.server = Some("imap.mail.me.com".into());
            a.rights.can_send = true;
            a.identities = self.scene_addresses.iter().map(|x| serde_json::from_value(serde_json::json!({ "address": x, "name": "Jordan Reed", "default": x == first, "verified": true, "signature_html": "", "signature": "" }))).collect::<Result<_, _>>().unwrap_or_default();
            if let Some(address) = self.scene_no_from.clone() {
                a.identity_facts = vec![inbox_api::mail::IdentityFact { address, unusable: None, checked_ms: Some(5), passed: Some(false), why: Some("refused".into()) }];
            }
        }
        if self.scene_one {
            self.accounts.truncate(1);
        }
        if self.scene_own {
            for (n, a) in self.accounts.iter_mut().enumerate() {
                a.info.kind = if n % 2 == 0 { "imap" } else { "google" }.into();
                a.rights.can_send = true;
                a.rights.remote_writes = true;
                if a.identities.is_empty() {
                    let own = |address: &str, default: bool| serde_json::json!({ "address": address, "name": a.info.owner, "default": default, "verified": true, "signature_html": "", "signature": "" });
                    let first = a.info.address.clone().unwrap_or_default();
                    let all = if n == 0 { vec![own(&first, true), own("hello@jordan-ellis.example", false)] } else { vec![own(&first, true)] };
                    a.identities = serde_json::from_value(all.into()).unwrap_or_default();
                }
            }
        }
        if let Some(ms) = self.scene_offline {
            self.network = inbox_api::NetworkPath::Offline;
            for a in &mut self.accounts {
                a.info.kind = "imap".into();
                a.prefetch.path = inbox_api::NetworkPath::Offline;
                a.last_synced_ms = Some(ms);
                a.trouble = Some(inbox_api::Trouble { kind: inbox_api::TroubleKind::Offline, since_ms: ms, attempts: 1, next_attempt_ms: None, reason: Some("networkGone") });
            }
        }
        if self.scene_refused && let Some(a) = self.accounts.first_mut() {
            a.info.kind = "imap".into();
            let id = a.info.id.clone();
            if let Some(b) = self.boxes.iter_mut().find(|b| b.account == id && !b.hidden && Role::of(&b.role) == Role::Other && b.name != inbox_api::SNOOZE_LABEL) {
                b.refused = true;
            }
        }
        if self.scene_sent
            && let Some(id) = self.accounts.first().map(|a| a.info.id.clone())
            && let Some(b) = self.boxes.iter_mut().find(|b| b.account == id && matches!(Role::of(&b.role), Role::Archive | Role::All | Role::Sent))
        {
            b.role = "sent".into();
            b.name = "Sent".into();
            b.leaf = "Sent".into();
        }
        if let Some(cfg) = self.scene_sidebar {
            let templates: &[(&str, &str, &str, &str, &str, f32)] = &[
                ("acct-personal", "Personal", "google", "jordan@ellis-family.example", "imap.gmail.com", 215.0),
                ("acct-work", "Work", "imap", "jordan@fieldnote.example", "imap.mail.me.com", 145.0),
                ("acct-studio", "Studio", "imap", "hello@wrenandfox.example", "imap.fastmail.com", 32.0),
                ("acct-board", "Northstar Advisory Board", "microsoft", "jordan.director@northstar-advisory.example", "outlook.office365.com", 265.0),
                ("acct-proton", "Encrypted Legal Archive", "imap", "counsel.records@wrenandfox-legal.example", "imap.proton.me", 295.0),
                ("acct-yahoo", "Family Newsletter & Receipts", "imap", "household.receipts@ellis-home.example", "imap.mail.yahoo.com", 330.0),
                ("acct-press", "Press & Editorial Inquiries", "google", "editorial.desk@fieldnote-press.example", "imap.gmail.com", 180.0),
                ("acct-ops", "Infrastructure & Billing Ops", "imap", "cloud-operations-alerts@subsidiaries.fieldnote.example", "imap.fieldnote.example", 85.0),
            ];
            let base = self.accounts.first().cloned();
            if let Some(proto) = base {
                let want = cfg.account_count.clamp(1, templates.len());
                let mut rebuilt = Vec::with_capacity(want);
                for (idx, &(id, name, kind, addr, server, hue)) in templates.iter().take(want).enumerate() {
                    let mut a = self.accounts.get(idx).cloned().unwrap_or_else(|| proto.clone());
                    if idx >= self.accounts.len() {
                        a.info.id = id.to_owned();
                    }
                    a.info.name = name.to_owned();
                    a.info.kind = kind.to_owned();
                    a.info.address = Some(addr.to_owned());
                    a.info.hue = hue;
                    a.server = Some(server.to_owned());
                    a.rights.can_send = true;
                    a.rights.remote_writes = true;
                    a.sync = SyncState::Idle;
                    a.trouble = None;
                    if cfg.include_signin_problem && idx == (if want > 1 { 1 } else { 0 }) {
                        a.sync = SyncState::SignInNeeded;
                        a.trouble = Some(inbox_api::Trouble {
                            kind: inbox_api::TroubleKind::SignIn,
                            since_ms: 1,
                            attempts: 3,
                            next_attempt_ms: None,
                            reason: None,
                        });
                    } else if want >= 6 && idx == 3 {
                        a.sync = SyncState::Syncing { pages: 2 };
                    } else if want >= 6 && idx == 5 {
                        a.prefetch.path = inbox_api::NetworkPath::Offline;
                    }
                    rebuilt.push(a);
                }
                self.accounts = rebuilt;
                // Ensure every account has an inbox box so unread counts and switching work cleanly.
                for (idx, a) in self.accounts.iter().enumerate() {
                    let has_inbox = self.boxes.iter().any(|b| b.account == a.info.id && Role::of(&b.role) == Role::Inbox);
                    if !has_inbox {
                        self.boxes.push(BoxInfo {
                            account: a.info.id.clone(),
                            id: format!("{}:inbox", a.info.id),
                            name: "INBOX".into(),
                            role: "inbox".into(),
                            count: Count { total: 12 + idx * 3, unread: match idx { 0 => 4, 1 => 0, 2 => 18, _ => idx } },
                            parent: None,
                            leaf: "INBOX".into(),
                            depth: 0,
                            hidden: false,
                            backfill: inbox_api::BoxBackfill::Complete,
                            refused: false,
                            assigned: true,
                            suggested_role: None,
                            color: None,
                            provider: None,
                            provider_unit: None,
                        });
                    }
                }
            }
            // Ensure real-account standard folders (Drafts, Sent, Spam, Trash, Starred, Archive) appear.
            for (uid, uname, urole) in [
                ("@drafts", "Drafts", "drafts"),
                ("@sent", "Sent", "sent"),
                ("@junk", "Spam", "junk"),
            ] {
                if !self.unified.iter().any(|b| b.id == uid) {
                    self.unified.push(BoxInfo {
                        account: String::new(),
                        id: uid.into(),
                        name: uname.into(),
                        role: urole.into(),
                        count: Count { total: if urole == "drafts" { 2 } else { 0 }, unread: 0 },
                        parent: None,
                        leaf: uname.into(),
                        depth: 0,
                        hidden: false,
                        backfill: inbox_api::BoxBackfill::Complete,
                        refused: false,
                        assigned: true,
                        suggested_role: None,
                        color: None,
                        provider: None,
                        provider_unit: None,
                    });
                }
            }
            if cfg.counts_stress {
                self.inbox = Count { total: 4, unread: 4 };
                self.needs_you = vec![("@inboxes".into(), Count { total: 4, unread: 4 })];
                if let Some(b) = self.boxes.iter_mut().find(|b| b.id == BUCKET_EVERYTHING_ELSE) {
                    b.count = Count { total: 1240, unread: 1240 };
                } else {
                    self.boxes.push(BoxInfo {
                        account: String::new(),
                        id: BUCKET_EVERYTHING_ELSE.into(),
                        name: "Other".into(),
                        role: String::new(),
                        count: Count { total: 1240, unread: 1240 },
                        parent: None,
                        leaf: "Other".into(),
                        depth: 0,
                        hidden: false,
                        backfill: inbox_api::BoxBackfill::Complete,
                        refused: false,
                        assigned: false,
                        suggested_role: None,
                        color: None,
                        provider: None,
                        provider_unit: None,
                    });
                }
            }
            if cfg.many_labels
                && let Some(first_acct) = self.accounts.first().map(|a| a.info.id.clone())
            {
                let extra = [
                    ("lbl-clients", "Clients", None, 0u8, 6usize),
                    ("lbl-clients-a", "Castell Bakehouse", Some("lbl-clients"), 1, 2),
                    ("lbl-clients-b", "Wren & Fox", Some("lbl-clients"), 1, 4),
                    ("lbl-finance", "Finance", None, 0, 0),
                    ("lbl-tax", "Taxes 2026", None, 0, 14),
                    ("lbl-travel", "Travel & Flights", None, 0, 3),
                    ("lbl-design", "Design Reviews", None, 0, 0),
                    ("lbl-legal", "Contracts & Legal", None, 0, 1),
                    ("lbl-home", "Home Renovation", None, 0, 0),
                    ("lbl-reading", "Long Reads", None, 0, 27),
                    ("lbl-events", "Conferences", None, 0, 0),
                ];
                for (id, name, parent, depth, unread) in extra {
                    if !self.boxes.iter().any(|b| b.id == id) {
                        self.boxes.push(BoxInfo {
                            account: first_acct.clone(),
                            id: id.into(),
                            name: name.into(),
                            role: String::new(),
                            count: Count { total: unread + 3, unread },
                            parent: parent.map(str::to_owned),
                            leaf: name.into(),
                            depth: usize::from(depth),
                            hidden: false,
                            backfill: inbox_api::BoxBackfill::Complete,
                            refused: false,
                            assigned: false,
                            suggested_role: None,
                            color: None,
                            provider: None,
                            provider_unit: None,
                        });
                    }
                }
            }
        }
        let Some(t) = self.scene_trouble else { return };
        // (The rest are the person's too, and well: the one that stopped is named.)
        for a in self.accounts.iter_mut().skip(1) {
            a.info.kind = "google".into();
        }
        if let Some(a) = self.accounts.first_mut() {
            a.info.kind = "imap".into();
            a.sync = if t.kind == inbox_api::TroubleKind::SignIn { SyncState::SignInNeeded } else { SyncState::Retry { cause: Fault::Offline, delay: std::time::Duration::from_secs(300) } };
            a.trouble = Some(t);
            a.last_synced_ms = Some(t.since_ms);
        }
    }

    /// An empty directory that already knows when accounts last finished syncing.
    pub fn seeded(synced: &std::collections::HashMap<String, i64>) -> Dir {
        let progress = synced.iter().map(|(a, ms)| (a.clone(), Progress { synced_ms: Some(*ms), ..Progress::default() })).collect();
        Dir { progress, ..Dir::default() }
    }

    /// Takes a new page, keeping what the app saw of each account's syncs. Whether it says
    /// anything the last one didn't, but for its revision: one is read after most changes to the
    /// mail, and most change nothing here.
    pub fn replace(&mut self, page: DirectoryPage) -> bool {
        let meta_same = self.ready
            && self.accounts.len() == page.accounts.len()
            && self.accounts.iter().zip(&page.accounts).all(|(a, b)| {
                a.info.id == b.info.id
                    && a.info.name == b.info.name
                    && a.info.address == b.info.address
                    && a.info.hue.to_bits() == b.info.hue.to_bits()
                    && a.identities.len() == b.identities.len()
                    && a.identities.iter().zip(&b.identities).all(|(x, y)| x.default == y.default && x.address.eq_ignore_ascii_case(&y.address))
            });
        let row_meta_rev = if meta_same { self.row_meta_rev } else { self.row_meta_rev + 1 };
        let progress = std::mem::take(&mut self.progress);
        let repair = match &page.repaired {
            None => RepairSay::None,
            Some(r) if let Some(words) = r.precious_lost.then(|| crate::words::repair_lost(r.tables.iter().map(|(name, _, _)| name.as_str()), r.resync)).flatten() => RepairSay::Lost(words),
            Some(r) if r.resync => RepairSay::Downloading,
            Some(_) => RepairSay::Quiet,
        };
        // Every field by name, so a new one can't be left out of what counts as news.
        let DirectoryPage { repairing, network, download_anyway, leaves_replies, disk_full, damaged, repaired: _, failed_sign_in, revision: _, accounts, boxes, unified, inbox, provider_inbox, needs_you, provider_starred, starred } = &page;
        let news = !self.ready
            || self.unreadable
            || self.repair != repair
            || self.accounts != *accounts
            || self.boxes != *boxes
            || self.unified != *unified
            || self.needs_you != *needs_you
            || (&self.inbox, &self.starred, &self.provider_inbox, &self.provider_starred) != (inbox, starred, provider_inbox, provider_starred)
            || (&self.disk_full, &self.damaged, &self.download_anyway, &self.leaves_replies, &self.network, &self.repairing) != (disk_full, damaged, download_anyway, leaves_replies, network, repairing)
            || self.failed_sign_in != *failed_sign_in;
        *self = Dir { revision: page.revision, row_meta_rev, accounts: page.accounts, boxes: page.boxes, unified: page.unified, inbox: page.inbox, starred: page.starred, provider_inbox: page.provider_inbox, needs_you: page.needs_you, provider_starred: page.provider_starred, progress, ready: true, disk_full: page.disk_full, damaged: page.damaged, unreadable: false, download_anyway: page.download_anyway, leaves_replies: page.leaves_replies, network: page.network, repairing: page.repairing, failed_sign_in: page.failed_sign_in.clone(), scene_trouble: self.scene_trouble, scene_refused: self.scene_refused, scene_addresses: std::mem::take(&mut self.scene_addresses), scene_no_from: self.scene_no_from.take(), scene_offline: self.scene_offline, scene_one: self.scene_one, scene_sent: self.scene_sent, scene_own: self.scene_own, scene_sidebar: self.scene_sidebar, repair };
        self.progress.retain(|(a, _)| self.accounts.iter().any(|x| x.info.id == *a));
        crate::parts::mark::set_marks(&self.accounts);
        let now = inbox_core::time::since_epoch().as_millis() as i64;
        for a in &self.accounts {
            let id = a.info.id.clone();
            let at = match self.progress.iter().position(|(x, _)| *x == id) {
                Some(i) => i,
                None => {
                    self.progress.push((id, Progress::default()));
                    self.progress.len() - 1
                }
            };
            let p = &mut self.progress[at].1;
            // The pace is measured while it downloads: a pause starts it again after (6W8: the
            // paused minutes made "about 24 hours left" of fifteen minutes).
            if matches!(a.backfill, inbox_api::BackfillState::NotStarted | inbox_api::BackfillState::Partial) && a.inventory.paused.is_none() {
                p.pace_from.get_or_insert((now, a.inventory.messages));
            } else {
                p.pace_from = None;
            }
            if a.repair.pending == 0 {
                p.repair_since = None;
                p.repair_seen = None;
            } else if a.repair.active {
                p.repair_since.get_or_insert(now);
                p.repair_seen = Some(now);
            }
        }
        self.troubled();
        news
    }

    /// Where this account stands with its server (Reach).
    pub fn reach(&self, account: &str) -> Reach {
        let Some(a) = self.account(account) else { return Reach::Ok };
        match &a.sync {
            SyncState::SignInNeeded | SyncState::Retry { cause: Fault::AuthRequired | Fault::Credentials, .. } => Reach::SignIn,
            SyncState::Retry { cause: Fault::RateLimited(_), .. } => Reach::Paused,
            SyncState::Retry { cause: Fault::Offline, .. } => Reach::Offline,
            SyncState::Retry { .. } => Reach::CantSync,
            _ if a.prefetch.path == inbox_api::NetworkPath::Offline => Reach::Offline,
            _ => Reach::Ok,
        }
    }

    pub fn account(&self, id: &str) -> Option<&Account> {
        self.accounts.iter().find(|a| a.info.id == id)
    }

    /// By its id, or by its name where no other has that.
    pub fn called(&self, which: &str) -> Option<&Account> {
        inbox_api::account_called(&self.accounts, which)
    }

    pub fn rights(&self, account: &str) -> Rights {
        self.account(account).map_or(Rights::ALL, Rights::of)
    }

    /// Whether this account files in folders (`folders`); an unknown one doesn't.
    pub fn folders(&self, account: &str) -> bool {
        self.account(account).is_some_and(folders)
    }

    /// Whether some account here files by labels (Gmail).
    pub fn any_labels(&self) -> bool {
        self.accounts.iter().any(|a| !folders(a))
    }

    /// Only the demo accounts: no account of the person's own is connected.
    pub fn demo(&self) -> bool {
        !self.accounts.is_empty() && self.accounts.iter().all(|a| a.info.kind == "synthetic")
    }

    /// No account at all (a new person, the demo off): the window is its own empty frame with
    /// one action, "Add your mail".
    pub fn none(&self) -> bool {
        self.ready && self.accounts.is_empty()
    }

    /// An account of the person's own (not the demo's) is here.
    pub fn own(&self) -> bool {
        self.accounts.iter().any(|a| a.info.kind != "synthetic")
    }

    pub fn boxes_of<'a>(&'a self, account: &'a str) -> impl Iterator<Item = &'a BoxInfo> + 'a {
        self.boxes.iter().filter(move |b| b.account == account)
    }

    /// A mailbox, one account's or a cross-account scope ("@sent").
    pub fn mailbox(&self, id: &MailboxId) -> Option<&BoxInfo> {
        self.boxes.iter().chain(&self.unified).find(|b| b.id == id.as_str())
    }

    /// The names of an account's folders that aren't updating.
    pub fn refused(&self, account: &str) -> Vec<&str> {
        self.boxes.iter().filter(|b| b.account == account && backfill(b) == Backfill::Refused).map(|b| b.name.as_str()).collect()
    }

    /// Folders that were synced before and stopped updating (excluding folders that never opened,
    /// so the sidebar foot doesn't keep a permanent line for a shared folder nobody may read).
    pub fn stopped_folders(&self, account: &str) -> Vec<&str> {
        self.boxes
            .iter()
            .filter(|b| b.account == account && b.refused && b.backfill != inbox_api::BoxBackfill::Unknown)
            .map(|b| b.name.as_str())
            .collect()
    }

    pub fn inbox_of(&self, account: &str) -> Option<&BoxInfo> {
        self.boxes.iter().find(|b| b.account == account && Role::of(&b.role) == Role::Inbox)
    }

    /// This computer has no network, as the system says it.
    pub fn offline(&self) -> bool {
        self.network == inbox_api::NetworkPath::Offline
    }

    /// The scope a mailbox belongs to's account, if it's one account's mailbox.
    pub fn account_of(&self, scope: &MailScope) -> Option<&Account> {
        match scope {
            MailScope::Mailbox(id) => self.mailbox(id).and_then(|b| self.account(&b.account)),
            _ => None,
        }
    }

    /// An account still in its first download of older mail: its counts are of what's here so
    /// far and climb as the rest comes (Ryan's 11, then 1,270), so they aren't shown yet. Gmail
    /// says how much there is (of_about); IMAP doesn't, so its backfill state alone.
    pub fn first_pass(a: &Account) -> bool {
        // Only an account that's downloading: one signed out, removed, or with trouble the
        // person must fix doesn't hold its counts back (it might stay Partial for good).
        let downloading = !crate::parts::accounts::sign_in_refused(a) && a.sync != inbox_api::SyncState::Removed && !a.trouble.as_ref().is_some_and(crate::words::trouble_acts);
        let partial = downloading && matches!(a.backfill, inbox_api::BackfillState::NotStarted | inbox_api::BackfillState::Partial);
        if a.info.kind == "google" { partial && (a.inventory.eta.is_some() || a.inventory.of_about.is_some_and(|all| all > a.inventory.messages)) } else { partial && a.info.kind != "synthetic" }
    }

    /// An account of the person's own whose first download isn't over: never checked, or older
    /// mail still to come.
    pub fn downloading(a: &Account) -> bool {
        a.info.kind != "synthetic" && (a.last_checked_ms.is_none() || matches!(a.backfill, inbox_api::BackfillState::NotStarted | inbox_api::BackfillState::Partial))
    }

    /// Its counts are only of what's here so far: its first download is under way, or has begun
    /// and the server hasn't said yet how much there is.
    pub fn climbing(a: &Account) -> bool {
        let stopped = crate::parts::accounts::sign_in_refused(a) || a.sync == SyncState::Removed || a.trouble.as_ref().is_some_and(crate::words::trouble_acts);
        let unknown = a.info.kind == "google" && a.inventory.of_about.is_none() && a.backfill != inbox_api::BackfillState::Complete;
        Self::first_pass(a) || (unknown && !stopped)
    }

    /// The unread count to show for a place: none while an account it covers is in its first
    /// download (round 17: a number that will be wrong isn't shown; the sidebar's foot says how
    /// far the download is).
    /// Whether an account a place covers is in its first download.
    pub fn unsettled(&self, scope: &MailScope) -> bool {
        let mid = |acc: &str| self.account(acc).is_some_and(Self::climbing);
        match scope {
            MailScope::Mailbox(id) => match self.mailbox(id) {
                Some(b) if !b.account.is_empty() => mid(&b.account),
                _ => self.accounts.iter().any(Self::climbing),
            },
            _ => self.accounts.iter().any(Self::climbing),
        }
    }

    pub fn shown_unread(&self, scope: &MailScope) -> usize {
        if matches!(scope, MailScope::Inboxes) || matches!(scope, MailScope::Mailbox(id) if self.mailbox(id).is_some_and(|b| b.role == "inbox")) {
            return self.unread(scope);
        }
        if self.unsettled(scope) { self.provider_unread(scope).unwrap_or(0) } else { self.unread(scope) }
    }

    /// The provider's own unread figure for a place, while the engine's local one is still
    /// climbing (the engine's round 12: BoxInfo.provider, DirectoryPage.provider_inbox /
    /// provider_starred; Gmail counts conversations, IMAP messages). None: no number shows.
    pub fn provider_unread(&self, scope: &MailScope) -> Option<usize> {
        match scope {
            MailScope::Inboxes => self.provider_inbox.as_ref().map(|c| c.unread),
            MailScope::Starred => self.provider_starred.as_ref().map(|c| c.unread),
            MailScope::Mailbox(id) => self.mailbox(id).and_then(|b| b.provider.as_ref()).map(|c| c.unread),
        }
    }

    /// How many conversations an inbox's Needs you has; None from an engine that doesn't say.
    pub fn needs_you(&self, inbox: &MailScope) -> Option<usize> {
        self.needs_you.iter().find(|(id, _)| id == inbox.mailbox_id()).map(|(_, c)| c.total)
    }

    /// The unread count for a scope.
    pub fn unread(&self, scope: &MailScope) -> usize {
        match scope {
            MailScope::Inboxes => self.inbox.unread,
            MailScope::Starred => self.starred.unread,
            MailScope::Mailbox(id) => self.mailbox(id).map_or(0, |b| b.count.unread),
        }
    }

    /// Unread count for an Aplos sidebar bucket (`0` while quiet or uncounted).
    pub fn bucket_unread(&self, bucket: SidebarBucket) -> usize {
        if !bucket_counted(bucket) {
            return 0;
        }
        self.shown_unread(&bucket_scope(bucket))
    }

    /// "Inbox", "Starred", a sidebar bucket's name, an account's name for its inbox, or a mailbox's name.
    pub fn scope_title(&self, scope: &MailScope) -> String {
        match scope {
            MailScope::Inboxes => "Inbox".into(),
            MailScope::Starred => "Starred".into(),
            MailScope::Mailbox(id) => {
                if let Some(bucket) = bucket_of(scope) {
                    return bucket.label().into();
                }
                if id.as_str() == "@live" {
                    return "All mail".into();
                }
                match self.mailbox(id) {
                    Some(b) if Role::of(&b.role) == Role::Inbox => self.account(&b.account).map_or_else(|| "Inbox".into(), |a| a.info.name.clone()),
                    Some(b) => b.name.clone(),
                    None => "Inbox".into(),
                }
            }
        }
    }

    /// What an empty list says instead of "nothing here" while it may only be empty for now: an
    /// account in it is still on its first sync, or that sync is waiting on its server or a
    /// sign-in; or it synced before and new mail hasn't been coming in for a while. None once every
    /// account in it is in step (or for the demo mail).
    pub fn empty_note(&self, scope: &MailScope, clock: &LocalClock) -> Option<String> {
        if self.demo() {
            return None;
        }
        let accounts: Vec<&Account> = match scope {
            MailScope::Mailbox(id) => self.mailbox(id).and_then(|b| self.account(&b.account)).into_iter().collect(),
            _ => self.accounts.iter().collect(),
        };
        // (A place over every account, as All mail and the sidebar's buckets are, names none.)
        let covers: Vec<&Account> = if accounts.is_empty() { self.accounts.iter().collect() } else { accounts.clone() };
        // An empty place over a connection that doesn't work isn't "Inbox zero".
        let behind = covers.iter().find_map(|a| behind(line_name(a), crate::parts::accounts::sign_in_refused(a), a.trouble.as_ref(), a.last_synced_ms, clock));
        // First syncs only: an account that synced before, on any run, isn't one.
        let first: Vec<&Account> = accounts.into_iter().filter(|a| self.never_synced(a)).collect();
        let named = |list: &[&Account]| match list {
            [one] => line_name(one).to_owned(),
            many => format!("{} accounts", many.len()),
        };
        let syncing: Vec<&Account> = first.iter().copied().filter(|a| matches!(a.sync, SyncState::Syncing { .. })).collect();
        if !syncing.is_empty() {
            // How far it is, so the wait for a first inbox visibly moves.
            return Some(match syncing.as_slice() {
                [one] => syncing_so_far(line_name(one), self.progress(&one.info.id).added),
                many => format!("Syncing {}…", named(many)),
            });
        }
        let waiting: Vec<&Account> = first.iter().copied().filter(|a| matches!(a.sync, SyncState::Retry { .. })).collect();
        if !waiting.is_empty() {
            return Some(format!("Waiting for {} to be reachable.", named(&waiting)));
        }
        let signin: Vec<&Account> = first.iter().copied().filter(|a| a.sync == SyncState::SignInNeeded).collect();
        if !signin.is_empty() {
            let verb = if signin.len() == 1 { "needs" } else { "need" };
            return Some(format!("{} {verb} to be signed in again.", named(&signin)));
        }
        // Checked once, and its first download is still under way.
        let coming: Vec<&Account> = match scope {
            MailScope::Mailbox(_) => Vec::new(),
            _ => self.accounts.iter().filter(|a| Self::climbing(a)).collect(),
        };
        if !coming.is_empty() {
            return Some(format!("Syncing {}…", named(&coming)));
        }
        // A mailbox is empty for good only once the engine has all of its mail (its backfill
        // Complete); before that, what's true for that mailbox.
        if let MailScope::Mailbox(id) = scope
            && let Some(b) = self.mailbox(id)
        {
            let a = self.account(&b.account);
            let syncing = a.is_some_and(|a| matches!(a.sync, SyncState::Syncing { .. }));
            return match backfill(b) {
                Backfill::Complete => behind,
                // (What is wrong with the whole account comes first.)
                Backfill::Refused => behind.or_else(|| Some(crate::words::FOLDER_REFUSED.to_owned())),
                Backfill::Pending if syncing => Some(match a.and_then(downloaded) {
                    Some(words) => format!("Nothing here yet: {words}."),
                    None => "Nothing here yet. Older mail is still downloading.".to_owned(),
                }),
                Backfill::Pending => Some(match a {
                    Some(a) => format!("Nothing here yet. Older mail comes down when {} syncs.", a.info.name),
                    None => "Nothing here yet. Older mail is still to come down.".to_owned(),
                }),
                // Its account is reading it now: say so, not that nobody has looked.
                Backfill::Unknown if syncing => Some("Checking for mail here…".to_owned()),
                Backfill::Unknown => Some("Not checked yet.".to_owned()),
            };
        }
        behind
    }

    /// The account hasn't finished a sync on any run: its first download is all it has. (A check
    /// records last_checked_ms as it starts, a failed one too, so that doesn't say it has synced.)
    pub fn never_synced(&self, a: &Account) -> bool {
        let p = self.progress(&a.info.id);
        p.synced_ms.is_none() && p.checked_ms.is_none() && a.last_synced_ms.is_none()
    }

    pub fn progress(&self, account: &str) -> Progress {
        self.progress.iter().find(|(a, _)| a == account).map(|(_, p)| p.clone()).unwrap_or_default()
    }

    /// The engine reported an account's sync state. Returns whether that's news: something drawn may
    /// say something else now. A routine round's folders with nothing new aren't, nor is another
    /// look at an account that stays idle. A round's start and its end always are: anything that
    /// draws in between shows the account syncing, and only the end takes that back.
    pub fn set_sync(&mut self, account: &str, state: SyncState, delta: &Delta, now_ms: i64) -> bool {
        let (added, pages) = (delta.added, delta.pages);
        let routine = delta.added + delta.removed + delta.flags + delta.labels == 0
            && self.account(account).is_some_and(|a| {
                let same = matches!((&a.sync, &state), (SyncState::Syncing { .. }, SyncState::Syncing { .. }) | (SyncState::Idle, SyncState::Idle));
                same && !self.never_synced(a) && !Self::downloading(a) && !Self::climbing(a)
            });
        // Without a time of the engine's, the one kept here is shown (parts/accounts.rs).
        let own_time = self.account(account).is_some_and(|a| a.last_synced_ms.is_none());
        let idle = state == SyncState::Idle;
        let finished = self.account(account).is_some_and(|a| matches!(a.sync, SyncState::Syncing { .. })) && state == SyncState::Idle;
        if let Some(a) = self.accounts.iter_mut().find(|a| a.info.id == account) {
            a.sync = state.clone();
        }
        self.troubled();
        let at = match self.progress.iter().position(|(a, _)| a == account) {
            Some(i) => i,
            None => {
                self.progress.push((account.to_owned(), Progress::default()));
                self.progress.len() - 1
            }
        };
        let p = &mut self.progress[at].1;
        // What the words go by (parts/accounts.rs): the count, whether there has been a check or a
        // sync at all, and the minute of the last one where that is what's shown.
        let said = |p: &Progress| (p.added, p.checked_ms.is_some(), p.synced_ms.is_some(), p.synced_ms.filter(|_| own_time).map(|ms| ms.div_euclid(60_000)));
        let before = said(p);
        if !delta.visible_check {
            p.added = added;
            p.pages = pages;
        }
        if delta.visible_check {
            p.checked_ms = Some(now_ms);
        }
        if finished || (delta.visible_check && idle) {
            p.synced_ms = Some(now_ms);
        }
        !routine || said(p) != before
    }
}

/// An account's initial for its mark.
pub fn initial(name: &str) -> char {
    name.chars().find(|c| c.is_alphanumeric()).map_or('?', |c| c.to_ascii_uppercase())
}

/// The kind of account, in words.
pub fn kind_name(kind: &str) -> &'static str {
    match kind {
        "synthetic" => "Demo",
        "imap" => "IMAP",
        "google" => "Google",
        _ => "Mail",
    }
}

/// An engine fault as one plain sentence.
/// What went wrong at the mail server, by kind, in the app's words (the engine's own sentences
/// name the app and "the provider").
fn provider_sentence(kind: FailureKind) -> &'static str {
    match kind {
        FailureKind::RateLimited => "The server asked Aplos Mail to slow down. Trying again shortly.",
        FailureKind::Permission => "The server doesn't allow this.",
        FailureKind::NotFound => "This mail is no longer on the server.",
        FailureKind::InvalidRequest => "The server turned this down. Try again later.",
        FailureKind::Refused => "The server refused. Try again in a moment.",
        FailureKind::Unavailable => "The server is unavailable for now. Aplos Mail tries again by itself.",
        FailureKind::InvalidResponse => "The server's answer couldn't be read.",
        FailureKind::Limit => "This message is too large to show.",
    }
}

pub fn sync_sentence(f: Fault) -> &'static str {
    match f {
        Fault::Provider(p) if p.kind == FailureKind::Limit => provider_sentence(FailureKind::InvalidResponse),
        _ => sentence(f),
    }
}

/// Why an invitation's answer didn't go. Nothing sends it later, so it never says it's tried again.
pub fn answer_unsent(f: Fault) -> String {
    let why = match f {
        Fault::Offline => "The server can't be reached.",
        Fault::RateLimited(_) => "The server is busy.",
        Fault::Invalid => return "This invitation can't be answered from here.".to_owned(),
        Fault::Provider(p) if p.reason == "invitationOver" => return "Your answer wasn't sent. This event is over.".to_owned(),
        Fault::Provider(p) if p.reason == "invitationOff" => return "Your answer wasn't sent. This event was called off or changed. Look for a newer email about it.".to_owned(),
        Fault::Provider(p) if p.reason == "invitationSeveral" => return crate::words::SEVERAL_EVENTS.to_owned(),
        Fault::Provider(p) if p.reason == "notInvited" => return "Your answer wasn't sent. The invitation is for an address this account doesn't have.".to_owned(),
        Fault::Provider(p) if p.kind == FailureKind::RateLimited => "The server is busy.",
        Fault::Provider(p) if p.kind == FailureKind::Unavailable => "The server is unavailable for now.",
        // What to do about the rest is in their own words.
        f => return format!("Your answer wasn't sent. {}", sentence(f)),
    };
    format!("Your answer wasn't sent. {why} Answer again later.")
}

pub fn sentence(f: Fault) -> &'static str {
    match f {
        Fault::Offline => "The server can't be reached. Aplos Mail tries again when it can.",
        Fault::AuthRequired => "The account needs to be signed in again.",
        Fault::Certificate => "The server's certificate isn't trusted.",
        Fault::ServerRefused => "The server refused. Try again in a moment.",
        Fault::Provider(p) if p.reason == "noSecretService" => p.sentence(),
        Fault::Provider(p) if p.reason == "companyChanged" => "Nothing was turned on: another AI is chosen on that Mac by now. Read who gets the mail, then turn it on again.",
        Fault::Provider(p) if p.reason == "aiNotReady" => "Nothing was turned on: the AI on that Mac isn't ready.",
        Fault::Provider(p) if p.reason == "onlyOnTheMac" => crate::words::ONLY_ON_THE_MAC,
        // The mailbox's own reasons (inbox-store's `Fault::from`), each after what didn't happen.
        // The engine's own, about no server (its `read::run`).
        Fault::Provider(p) if p.reason == "questionBroke" => "Something in your mail couldn't be read, so this can't be shown.",
        Fault::Provider(p) if p.reason == "cameMeanwhile" => "New mail has just come in, so it stays.",
        Fault::Provider(p) if p.reason == "addressElsewhere" => crate::words::OWN_ADDRESS_ELSEWHERE,
        Fault::Provider(p) if p.reason == "fromRewritten" => crate::words::OWN_ADDRESS_REWRITTEN,
        Fault::Provider(p) if p.reason == "changedSince" => "It was changed again since.",
        Fault::Provider(p) if p.reason == "undoTooLate" => "It's too late for that, or already undone.",
        Fault::Provider(p) if p.reason == "noTrashFolder" => "This account has no Trash folder.",
        Fault::Provider(p) if p.reason == "noArchiveFolder" => "This account has no Archive folder.",
        Fault::Provider(p) if p.reason == "noSpamFolder" => "This account has no Spam folder.",
        Fault::Provider(p) if p.reason == "noInboxFolder" => "This account has no Inbox folder.",
        Fault::Provider(p) if p.reason == "actionUnavailable" => "This account doesn't allow changes in that folder.",
        // Sort again and Catch up with OpenCode (the engine's `open_cannot_sort_again`).
        Fault::Provider(p) if p.reason == "openCodeSortsArrivals" => "Nothing was sorted again: this OpenCode model only sorts new mail as it arrives. To sort again, choose a model that writes in Settings › Sorting and AI.",
        Fault::Provider(p) if p.reason == "openCodeSortNone" => "Nothing was sorted: choose a model for sorting in Settings › Sorting and AI first.",
        Fault::Provider(p) if p.reason == "noAi" => "No AI is chosen, so nothing connects to OpenCode. Choose it in Settings › Sorting and AI first.",
        Fault::Provider(p) if p.reason == "openCodeSortOff" => "Nothing was sorted: OpenCode isn't connected. Connect it in Settings › Sorting and AI.",
        Fault::Provider(p) if p.reason == "openCodeSortAway" => "Nothing was sorted: OpenCode isn't running. Start it in Settings › Sorting and AI.",
        Fault::Provider(p) if p.reason == "appleDoesNotSort" => "Nothing was sorted: Apple Intelligence doesn't sort mail yet. To sort with AI, choose another provider in Settings › Sorting and AI.",
        Fault::Provider(p) => provider_sentence(p.kind),
        Fault::Credentials => concat!("Aplos Mail couldn't open ", mac!(keychain), ". Unlock it, then try again."),
        Fault::ReadOnly => crate::words::READ_ONLY,
        Fault::Stale => "Your mail changed just then. Try again.",
        Fault::Invalid => "Aplos Mail can't do that here.",
        Fault::Storage => concat!("The mail on ", mac!(), " couldn't be updated. Quit and reopen Aplos Mail", mac!(there), "."),
        Fault::Busy => "Another copy of Aplos Mail has this mail open. Quit it, then try again.",
        Fault::RateLimited(_) => "The server asked Aplos Mail to slow down. Trying again shortly.",
        Fault::Full | Fault::Closed => "Aplos Mail is busy. Try again in a moment.",
    }
}

/// An answer this build can't read, from a service that is newer (`inbox_client::UNREADABLE`).
pub fn unread(f: &Fault) -> bool {
    matches!(f, Fault::Provider(p) if p.reason == "unreadableAnswer")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_empty_place_never_hides_an_account_that_stopped_syncing() {
        use inbox_api::{Trouble, TroubleKind};
        let clock = LocalClock::now();
        let ago = |minutes: i64, kind| Trouble { kind, since_ms: clock.now_ms - minutes * 60_000, attempts: 1, next_attempt_ms: None, reason: None };
        let says = |sign_in, t: Option<&Trouble>| behind("Work", sign_in, t, Some(clock.now_ms - 3_600_000), &clock);
        assert_eq!(says(false, None), None);
        // A try that failed a moment ago leaves Inbox zero alone.
        assert_eq!(says(false, Some(&ago(1, TroubleKind::Unavailable))), None);
        assert_eq!(says(false, Some(&ago(1, TroubleKind::Offline))).as_deref(), Some(crate::words::OFFLINE_LINE));
        assert!(says(false, Some(&ago(30, TroubleKind::Unavailable))).is_some_and(|w| w.contains("Work hasn't synced since")));
        // What only the person can put right is said at once.
        assert!(says(true, None).is_some_and(|w| w.contains("Work needs to be signed in again")));
        assert!(says(false, Some(&ago(0, TroubleKind::Certificate))).is_some_and(|w| w.contains("isn't trusted")));
    }

    #[test]
    fn an_undo_that_fails_says_why() {
        let said = |reason: &'static str| sentence(Fault::Provider(inbox_api::ProviderFailure::local(FailureKind::InvalidRequest, reason)));
        assert_eq!(said("changedSince"), "It was changed again since.");
        assert_eq!(said("undoTooLate"), "It's too late for that, or already undone.");
        assert_eq!(said("noTrashFolder"), "This account has no Trash folder.");
    }

    #[test]
    fn an_answer_that_didnt_go_never_says_it_will() {
        for f in [Fault::Offline, Fault::RateLimited(1), Fault::AuthRequired, Fault::Certificate, Fault::ServerRefused, Fault::Stale, Fault::Invalid, Fault::Full, Fault::Closed] {
            let said = answer_unsent(f.clone());
            assert!(!said.contains("tries again") && !said.contains("Trying again"), "{f:?}: {said}");
        }
        assert_eq!(answer_unsent(Fault::Offline), "Your answer wasn't sent. The server can't be reached. Answer again later.");
    }

    #[test]
    fn the_same_directory_again_is_no_news() {
        let page = || DirectoryPage {
            repairing: false, network: inbox_api::NetworkPath::Unknown, download_anyway: false, leaves_replies: true, disk_full: false, damaged: false,
            repaired: None, failed_sign_in: None, revision: 1, accounts: vec![], boxes: vec![], unified: vec![],
            inbox: inbox_api::Count { total: 3, unread: 1 }, provider_inbox: None, needs_you: Default::default(), provider_starred: None, starred: Default::default(),
        };
        let mut dir = Dir::default();
        assert!(dir.replace(page()), "the first is");
        assert!(!dir.replace(DirectoryPage { revision: 2, ..page() }), "a later revision alone isn't");
        assert_eq!(dir.revision, 2);
        assert!(dir.replace(DirectoryPage { inbox: inbox_api::Count { total: 3, unread: 0 }, ..page() }));
        assert!(dir.replace(DirectoryPage { needs_you: vec![("@inboxes".into(), inbox_api::Count { total: 2, unread: 2 })], ..page() }), "Needs you's count alone is");
        assert!(dir.replace(DirectoryPage { network: inbox_api::NetworkPath::Offline, ..page() }));
        // What the app itself put there since goes with the next one, so that one is news.
        assert!(!dir.replace(DirectoryPage { network: inbox_api::NetworkPath::Offline, ..page() }));
        dir.unreadable = true;
        assert!(dir.replace(DirectoryPage { network: inbox_api::NetworkPath::Offline, ..page() }));
    }

    #[test]
    fn bucket_helpers_match_aplos_scopes() {
        let rec = bucket_scope(SidebarBucket::ReceiptsRecords);
        let news = bucket_scope(SidebarBucket::Newsletters);
        let other = bucket_scope(SidebarBucket::EverythingElse);
        assert!(is_bucket_scope(&rec));
        assert!(is_bucket_scope(&news));
        assert!(is_bucket_scope(&other));
        assert!(!is_bucket_scope(&MailScope::Inboxes));
        assert_eq!(bucket_of(&rec), Some(SidebarBucket::ReceiptsRecords));
        assert_eq!(bucket_of(&news), Some(SidebarBucket::Newsletters));
        assert_eq!(bucket_of(&other), Some(SidebarBucket::EverythingElse));
        assert!(bucket_counted(SidebarBucket::Home));
        assert!(bucket_counted(SidebarBucket::EverythingElse));
        assert!(!bucket_counted(SidebarBucket::ReceiptsRecords));
        assert!(!bucket_counted(SidebarBucket::Newsletters));

        let dir = Dir::default();
        assert_eq!(dir.scope_title(&rec), "Receipts & Records");
        assert_eq!(dir.scope_title(&news), "Newsletters");
        assert_eq!(dir.scope_title(&other), "Other");
        assert_eq!(dir.scope_title(&MailScope::Mailbox(MailboxId::new("@live".to_owned()))), "All mail");
    }
}
