//! Folding a low-priority list by sender: which conversations go behind which sender's row.
//!
//! Two rules decide everything here. Mail that could matter is never folded: what the person
//! starred, wrote in or got from a person stays a row of its own. And two addresses are one sender
//! only when the mail says so: a company's own name on its own domain, or the very same name on the
//! same domain. When in doubt they stay two rows, which costs a line; joining two senders wrongly
//! would hide one behind the other.
use crate::{
    Result, Store,
    projection::{Facet, ListScope},
};
use inbox_api::{Ahead, Coming, Count, FoldMember, Key, SenderFold};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

/// A sender is folded from this many conversations; fewer show as they are.
pub const FOLD_FROM: usize = 2;
/// How many of a sender's addresses its row names.
const ADDRESSES: usize = 8;

/// Domains many unrelated senders send from: there, an address is a sender and the domain isn't.
const SHARED: &[&str] = &[
    "substack.com", "beehiiv.com", "buttondown.email", "buttondown.com", "ghost.io", "medium.com", "tinyletter.com", "convertkit.com", "convertkit-mail.com", "convertkit-mail2.com",
    "ck.page", "kit.com", "mailchimpapp.com", "mailchimpapp.net", "mcsv.net", "mailerlite.com", "sendgrid.net", "amazonses.com", "mailgun.org", "googlegroups.com", "groups.io",
    "shopifyemail.com", "myshopify.com", "squarespace-mail.com", "wixemails.com", "zendesk.com", "freshdesk.com", "intercom-mail.com", "hubspotemail.net", "patreon.com", "ccsend.com",
    "constantcontact.com", "klaviyomail.com", "eventbrite.com", "meetup.com", "calendly.com", "docusign.net", "stripe.com", "squareup.com", "toasttab.com",
];

/// A conversation as folding sees it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Slot {
    pub key: Key2,
    pub date: i64,
    pub unread: bool,
    /// Its sender's address (lowercase) and clean name: the newest message's.
    pub address: String,
    pub name: String,
    pub subject: String,
    pub preview: String,
    /// It stays a row of its own whatever its sender.
    pub alone: bool,
    /// Something in it is still to come.
    pub ahead: Option<Ahead>,
}
/// What the sorting read out of a conversation that can have a day still to come.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DayFacts {
    /// Its deadline, and whether that is a whole day (its UTC midnight).
    pub due: Option<(i64, bool)>,
    pub hero: Option<inbox_api::HeroFact>,
}
/// A mail that came after another from the same place (`Store::later_from`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Later {
    pub account: String,
    pub domain: String,
    pub date: i64,
    pub subject: String,
    pub preview: String,
    pub hero: Option<inbox_api::HeroFact>,
}
/// Account and conversation.
pub type Key2 = (String, String);

/// One row of a folded list, before any conversation is read in full.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Entry {
    Thread { key: Key, date: i64 },
    Sender(Box<SenderFold>),
}
impl Entry {
    /// What places it in the list: its (newest) conversation's date.
    pub fn date(&self) -> i64 {
        match self {
            Self::Thread { date, .. } => *date,
            Self::Sender(s) => s.newest,
        }
    }
    /// How many conversations it stands for.
    pub fn conversations(&self) -> usize {
        match self {
            Self::Thread { .. } => 1,
            Self::Sender(s) => s.count.total,
        }
    }
}

/// A name or a domain's label as letters and digits alone, lowercase: "The Post-Dispatch" and
/// "thepostdispatch" are one.
fn squash(s: &str) -> String {
    crate::people::fold(s).chars().filter(|c| c.is_alphanumeric()).collect()
}

/// The domain an address belongs to as a sender, when its other addresses could be the same
/// sender's: not a free mail service's, not one many senders share.
fn company(address: &str) -> Option<String> {
    let host = address.rsplit_once('@')?.1;
    let domain = inbox_domain::registrable(host)?;
    (!crate::intent::free_mail(&domain) && !SHARED.contains(&domain.as_str())).then_some(domain)
}

/// Whether `name` says the company at `domain`, in whole words from its start: "GitHub",
/// "GitHub Billing" at github.com, "Bank of Oak" at bankofoak.com; not "Mitchell Lab" at mit.edu.
fn says(name: &str, domain: &str) -> bool {
    let label = squash(domain.split('.').next().unwrap_or(""));
    let mut said = String::new();
    !label.is_empty()
        && name.split(|c: char| !c.is_alphanumeric()).any(|word| {
            said.push_str(&squash(word));
            said == label
        })
}

/// Each conversation's sender (`SenderFold::id`), for those that have one. `own` are the person's
/// own domains (a colleague is a person, not a company).
fn senders(slots: &[Slot], own: &BTreeSet<String>) -> Vec<Option<String>> {
    // What each address calls itself across the list: one that ever says its company's name is the
    // company's, whatever else it writes ("Dana Lee" from notifications@github.com).
    let mut names: HashMap<&str, BTreeSet<String>> = HashMap::new();
    for s in slots {
        names.entry(&s.address).or_default().insert(squash(&s.name));
    }
    let mut branded: BTreeSet<&str> = BTreeSet::new();
    for s in slots {
        if company(&s.address).is_some_and(|d| says(&s.name, &d)) {
            branded.insert(&s.address);
        }
    }
    slots
        .iter()
        .map(|s| {
            if s.address.is_empty() {
                return None;
            }
            let alone = || format!("ad:{}", s.address);
            Some(match company(&s.address).filter(|d| !own.contains(d)) {
                None => alone(),
                Some(d) if branded.contains(s.address.as_str()) => format!("co:{d}"),
                Some(d) => match names.get(s.address.as_str()).filter(|n| n.len() == 1).and_then(|n| n.first()).filter(|n| !n.is_empty()) {
                    // No name of its own (the address stands in for one) is no name in common.
                    Some(name) if *name != squash(&s.address) => format!("nm:{d}/{name}"),
                    _ => alone(),
                },
            })
        })
        .collect()
}

/// What a sender's row is called, from the names its conversations carry (newest first): the one
/// they share, the words they all begin with ("Amazon" for "Amazon Orders" and "Amazon Shipping"),
/// the one that is the company's, else the domain or address itself.
fn called(id: &str, names: &[&str]) -> String {
    let first = names.first().copied().unwrap_or_default();
    if names.iter().all(|n| squash(n) == squash(first)) && !first.is_empty() {
        return first.to_owned();
    }
    let rest = id.split_once(':').map_or(id, |v| v.1);
    if let Some(domain) = id.strip_prefix("co:") {
        let ours: Vec<&str> = names.iter().copied().filter(|n| says(n, domain)).collect();
        let words = |n: &'_ str| -> Vec<String> { n.split(|c: char| !c.is_alphanumeric() && c != '&' && c != '\'').filter(|w| !w.is_empty()).map(str::to_owned).collect() };
        if let Some((one, others)) = ours.split_first() {
            let mut shared = words(one);
            for n in others {
                let w = words(n);
                let same = shared.iter().zip(&w).take_while(|(a, b)| a.to_lowercase() == b.to_lowercase()).count();
                shared.truncate(same);
            }
            // Written as the company writes it where any of them does ("GitHub", not "github-bot"'s).
            let written = |n: &&str| words(n).into_iter().take(shared.len()).collect::<Vec<_>>().join(" ");
            let shared = ours.iter().map(written).find(|n| n.chars().any(char::is_uppercase)).unwrap_or_else(|| shared.join(" "));
            if says(&shared, domain) {
                return shared;
            }
            if let Some(shortest) = ours.iter().min_by_key(|n| n.chars().count()) {
                return (*shortest).to_owned();
            }
        }
    }
    // One address of a company's that never signs as it: the company as its mail names it anywhere
    // ("Hana Sato (Forgeline)"), else its domain. Anyone else's is their address.
    let domain = if id.starts_with("ad:") { company(rest) } else { rest.split('/').next().map(str::to_owned) };
    match domain {
        Some(d) => names.iter().find_map(|n| named(n, &d)).unwrap_or(d),
        None => rest.to_owned(),
    }
}

/// What one address is called wherever senders are listed (Cleanup), as its row in a folded list
/// is: by the names on its mail, newest first.
pub(crate) fn called_at(address: &str, names: &[&str]) -> String {
    match company(address) {
        Some(d) if names.iter().any(|n| says(n, &d)) => called(&format!("co:{d}"), names),
        _ => called(&format!("ad:{address}"), names),
    }
}

/// The company's name as it's written inside `name`, in whole words: "Forgeline" in "Hana Sato
/// (Forgeline)" at forgeline.com.
fn named(name: &str, domain: &str) -> Option<String> {
    let label = squash(domain.split('.').next().unwrap_or(""));
    let words: Vec<&str> = name.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
    (0..words.len()).find_map(|from| {
        let mut said = String::new();
        (from..words.len()).find_map(|to| {
            said.push_str(&squash(words[to]));
            (!label.is_empty() && said == label).then(|| words[from..=to].join(" "))
        })
    })
}

/// The folded list: one row a sender from `FOLD_FROM` conversations, placed where its newest one
/// is, everything else as it was. `slots` are newest first. A sender in `never` isn't folded,
/// named there by its id or by an address (`ad:`), so a new name on its mail doesn't fold it again.
pub fn fold(slots: Vec<Slot>, own: &BTreeSet<String>, never: &[String], open: &[String]) -> Vec<Entry> {
    let mut ids = senders(&slots, own);
    let mut n: BTreeMap<&str, usize> = BTreeMap::new();
    for (s, id) in slots.iter().zip(&mut ids) {
        if s.alone || id.as_ref().is_some_and(|i| never.contains(i)) || never.iter().any(|n| n.strip_prefix("ad:") == Some(s.address.as_str())) {
            *id = None;
        }
    }
    for id in ids.iter().flatten() {
        *n.entry(id).or_default() += 1;
    }
    let folds: BTreeSet<String> = n.into_iter().filter(|(_, n)| *n >= FOLD_FROM).map(|(id, _)| id.to_owned()).collect();
    let mut out: Vec<Entry> = vec![];
    let mut at: HashMap<&str, usize> = HashMap::new();
    let mut names: HashMap<&str, Vec<&str>> = HashMap::new();
    for (s, id) in slots.iter().zip(&ids) {
        let key = Key::new(&s.key.0, &s.key.1);
        let Some(id) = id.as_deref().filter(|i| folds.contains(*i)) else {
            out.push(Entry::Thread { key, date: s.date });
            continue;
        };
        names.entry(id).or_default().push(&s.name);
        let i = *at.entry(id).or_insert_with(|| {
            out.push(Entry::Sender(Box::new(SenderFold {
                id: id.to_owned(),
                name: String::new(),
                addresses: vec![],
                count: Count::default(),
                newest: s.date,
                subject: s.subject.clone(),
                preview: s.preview.clone(),
                members: vec![],
                open: open.iter().any(|o| o == id),
            })));
            out.len() - 1
        });
        let Entry::Sender(f) = &mut out[i] else { unreachable!("a sender's row") };
        f.members.push(FoldMember { key, unread: s.unread, ahead: s.ahead.map(|when| Box::new(Coming { when, subject: s.subject.clone(), preview: s.preview.clone() })) });
        if f.addresses.len() < ADDRESSES && !f.addresses.contains(&s.address) {
            f.addresses.push(s.address.clone());
        }
    }
    for e in &mut out {
        if let Entry::Sender(f) = e {
            f.name = names.get(f.id.as_str()).map(|n| called(&f.id, n)).unwrap_or_default();
            // (Stable: the rest stay newest first.)
            f.members.sort_by_key(|m| (m.ahead.is_none(), m.ahead.as_ref().map(|c| c.when)));
            f.recount();
        }
    }
    out
}

impl Store {
    /// Every conversation of a list (its facets' kinds, or all), newest first, with what folding
    /// asks about each. Starred and pinned mail, mail the person wrote in (a draft too) and mail from
    /// people are marked `alone`.
    pub fn fold_slots(&self, sc: ListScope<'_>, facets: Option<&[Facet]>) -> Result<Vec<Slot>> {
        let accounts = self.shown_accounts()?;
        let mut own: BTreeSet<String> = BTreeSet::new();
        for a in &accounts {
            own.extend(self.own_addresses(&a.id)?.into_iter().map(|v| v.trim().to_lowercase()));
        }
        let own_json = serde_json::to_string(&own).map_err(|_| crate::Error::Invalid("own addresses"))?;
        let accounts = serde_json::to_string(&accounts.iter().map(|a| a.id.as_str()).collect::<Vec<_>>()).map_err(|_| crate::Error::Invalid("accounts"))?;
        let pinned: bool = self.db.prepare_cached("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='pinned_conversation')")?.query_row([], |r| r.get(0))?;
        let pinned = if pinned { "EXISTS(SELECT 1 FROM pinned_conversation pc WHERE (pc.a,pc.conversation)=(x.a,x.id))" } else { "0" };
        // Pre-load open draft thread keys once (usually a handful) instead of scanning compose_draft
        // with json_extract per conversation in scope.
        let drafts: HashSet<Key2> = self
            .db
            .prepare_cached("SELECT a, json_extract(data,'$.thread') FROM compose_draft WHERE json_extract(data,'$.thread') IS NOT NULL")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let own_check = if own.is_empty() {
            "0"
        } else {
            "EXISTS(SELECT 1 FROM entries e WHERE (e.a,e.conversation)=(x.a,x.id) AND lower(trim(e.endpoint)) IN (SELECT value FROM json_each(?3)))"
        };
        let kinds = facets.map(|f| f.iter().map(|f| f.kind.as_str()).collect::<BTreeSet<_>>());
        let kinds = serde_json::to_string(&kinds).map_err(|_| crate::Error::Invalid("kinds"))?;
        let sql = format!(
            "SELECT x.a,x.id,x.date,x.u,c.title,lower(trim(coalesce(last.endpoint,''))),last.author,substr(coalesce(nullif(last.preview,''),(SELECT text FROM imap_snippet WHERE (a,entry)=(last.a,last.id)),''),1,400),
               x.f OR {pinned} OR coalesce((SELECT bundle FROM filing_override fo WHERE (fo.a,fo.conversation)=(x.a,x.id)),(SELECT bundle FROM filing f WHERE (f.a,f.id)=(x.a,x.id)),c.category)='People'
               OR {own_check}
             FROM {} x JOIN conversations c ON (c.a,c.id)=(x.a,x.id) JOIN entries last ON last.row_id={}
             WHERE x.a IN (SELECT value FROM json_each(?4)) AND (?5='null' OR x.kind IN (SELECT value FROM json_each(?5)))
             ORDER BY x.date DESC,x.a,x.id",
            sc.slots("?2", ""),
            crate::projection::newest("x.a,x.id", "e.row_id"),
        );
        Ok(self
            .db
            .prepare_cached(&sql)?
            .query_map(rusqlite::params![sc.id, sc.since, own_json, accounts, kinds], |r| {
                let key: Key2 = (r.get(0)?, r.get(1)?);
                let address: String = r.get(5)?;
                let author: String = r.get(6)?;
                let preview: Option<String> = r.get(7)?;
                let has_draft = drafts.contains(&key);
                Ok(Slot {
                    key,
                    date: r.get(2)?,
                    unread: r.get(3)?,
                    subject: r.get(4)?,
                    name: crate::text::best_name(&author, Some(&address)),
                    // "Someone via Group": the address is the group's and says nothing of who wrote.
                    alone: r.get::<_, bool>(8)? || has_draft || address.is_empty() || crate::text::relayed(&author),
                    address,
                    ahead: None,
                    preview: crate::text::preview(&preview.unwrap_or_default(), 300),
                })
            })?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// What came since `since_ms` from any address at these domains, and what the sorting read out of
    /// it: whether a bill has been paid since it was sent.
    pub fn later_from(&self, domains: &BTreeSet<String>, since_ms: i64) -> Result<Vec<Later>> {
        use rusqlite::OptionalExtension;
        if domains.is_empty() || !self.has_table("thread_triage")? {
            return Ok(vec![]);
        }
        // Fallback to SQL LIKE only if a caller passes LIKE wildcards in a domain string.
        if domains.iter().any(|d| d.contains('%') || d.contains('_')) {
            let domains = serde_json::to_string(domains).map_err(|_| crate::Error::Invalid("domains"))?;
            return Ok(self
                .db
                .prepare_cached(
                    "SELECT e.a,d.value,e.date_ms,c.title,substr(coalesce(nullif(e.preview,''),(SELECT text FROM imap_snippet WHERE (a,entry)=(e.a,e.id)),''),1,400),CASE WHEN instr(t.detail_json,'\"hero\":{')>0 THEN json_extract(t.detail_json,'$.summary.hero') END
                     FROM conversations c JOIN entries e ON (e.a,e.conversation)=(c.a,c.id)
                     JOIN json_each(?1) d ON lower(trim(e.endpoint)) LIKE '%@'||d.value OR lower(trim(e.endpoint)) LIKE '%.'||d.value
                     LEFT JOIN thread_triage t ON (t.a,t.conversation)=(c.a,c.id)
                     WHERE c.last_ms>=?2 AND e.date_ms>?2",
                )?
                .query_map(rusqlite::params![domains, since_ms], |r| {
                    let hero: Option<String> = r.get(5)?;
                    Ok(Later { account: r.get(0)?, domain: r.get(1)?, date: r.get(2)?, subject: r.get(3)?, preview: r.get(4)?, hero: hero.and_then(|h| serde_json::from_str(&h).ok()) })
                })?
                .collect::<rusqlite::Result<_>>()?);
        }
        // Index-backed single scan over recent conversations & entries, matching domain suffixes in
        // Rust in O(labels) per entry instead of a cartesian json_each × LIKE join in SQL.
        let mut by_lower: HashMap<String, Vec<&str>> = HashMap::with_capacity(domains.len());
        for d in domains {
            by_lower.entry(d.to_ascii_lowercase()).or_default().push(d.as_str());
        }
        let has_snippet = self.has_table("imap_snippet")?;
        let mut q = self.db.prepare_cached(
            "SELECT e.a,e.conversation,e.id,e.date_ms,e.endpoint,c.title,e.preview
             FROM conversations c INDEXED BY by_date
             JOIN entries e ON (e.a,e.conversation)=(c.a,c.id)
             WHERE c.last_ms>=?1 AND e.date_ms>?1 AND e.endpoint IS NOT NULL",
        )?;
        let mut snippet_q = if has_snippet {
            Some(self.db.prepare_cached("SELECT text FROM imap_snippet WHERE a=?1 AND entry=?2")?)
        } else {
            None
        };
        let mut hero_q = self.db.prepare_cached(
            "SELECT CASE WHEN instr(detail_json,'\"hero\":{')>0 THEN json_extract(detail_json,'$.summary.hero') END
             FROM thread_triage WHERE a=?1 AND conversation=?2",
        )?;
        let mut heroes: HashMap<Key2, Option<inbox_api::HeroFact>> = HashMap::new();
        let mut out = Vec::new();
        let mut matched: Vec<&str> = Vec::new();
        let mut rows = q.query([since_ms])?;
        while let Some(r) = rows.next()? {
            let endpoint: String = r.get(4)?;
            let norm = endpoint.trim().to_ascii_lowercase();
            matched.clear();
            for (i, &b) in norm.as_bytes().iter().enumerate() {
                if (b == b'@' || b == b'.')
                    && let Some(vals) = by_lower.get(&norm[i + 1..])
                {
                    for &v in vals {
                        if !matched.contains(&v) {
                            matched.push(v);
                        }
                    }
                }
            }
            if matched.is_empty() {
                continue;
            }
            let account: String = r.get(0)?;
            let conv: String = r.get(1)?;
            let entry_id: String = r.get(2)?;
            let date: i64 = r.get(3)?;
            let subject: String = r.get(5)?;
            let raw_preview: String = r.get(6)?;
            let preview_full = if raw_preview.is_empty() {
                if let Some(sq) = snippet_q.as_mut() {
                    sq.query_row(rusqlite::params![&account, &entry_id], |sr| sr.get::<_, String>(0)).optional()?.unwrap_or_default()
                } else {
                    String::new()
                }
            } else {
                raw_preview
            };
            let preview: String = preview_full.chars().take(400).collect();
            let key = (account.clone(), conv);
            let hero = if let Some(cached) = heroes.get(&key) {
                cached.clone()
            } else {
                let parsed = hero_q
                    .query_row(rusqlite::params![&key.0, &key.1], |hr| hr.get::<_, Option<String>>(0))
                    .optional()?
                    .flatten()
                    .and_then(|h| serde_json::from_str(&h).ok());
                heroes.insert(key, parsed.clone());
                parsed
            };
            for &domain in &matched {
                out.push(Later { account: account.clone(), domain: domain.to_owned(), date, subject: subject.clone(), preview: preview.clone(), hero: hero.clone() });
            }
        }
        Ok(out)
    }
    /// Every conversation in the inboxes, whatever its age, as folding sees it.
    pub fn inbox_slots(&self) -> Result<Vec<Slot>> {
        self.fold_slots(ListScope { id: crate::projection::INBOXES, since: i64::MIN, ignore_fresh: false, exclude_pinned: false, account: None }, None)
    }
    /// Where Home lists each conversation it has (its section's slug).
    pub fn home_sections(&self) -> Result<HashMap<Key2, String>> {
        Ok(self.db.prepare_cached("SELECT a,id,kind FROM scope_slot WHERE scope=?1")?.query_map([inbox_api::HOME_SCOPE], |r| Ok(((r.get(0)?, r.get(1)?), r.get(2)?)))?.collect::<rusqlite::Result<_>>()?)
    }
    /// What was read out of each of these conversations that has a day in it (`DayFacts`).
    pub fn day_facts(&self, keys: &[Key2]) -> Result<HashMap<Key2, DayFacts>> {
        if keys.is_empty() || !self.has_table("thread_triage")? {
            return Ok(HashMap::new());
        }
        let keys = serde_json::to_string(keys).map_err(|_| crate::Error::Invalid("conversation keys"))?;
        Ok(self
            .db
            .prepare_cached(
                "SELECT t.a,t.conversation,t.due_date_ms,t.due_date_only,CASE WHEN instr(t.detail_json,'\"hero\":{')>0 THEN json_extract(t.detail_json,'$.summary.hero') END
                 FROM json_each(?1) k CROSS JOIN thread_triage t ON (t.a,t.conversation)=(k.value->>0,k.value->>1)
                 WHERE t.due_date_ms IS NOT NULL OR instr(t.detail_json,'\"hero\":{')>0",
            )?
            .query_map([&keys], |r| {
                let hero: Option<String> = r.get(4)?;
                let due: Option<i64> = r.get(2)?;
                Ok(((r.get(0)?, r.get(1)?), DayFacts { due: due.zip(Some(r.get(3)?)), hero: hero.and_then(|h| serde_json::from_str(&h).ok()) }))
            })?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// The domains of the person's own addresses, free mail services' left out.
    pub fn own_domains(&self) -> Result<BTreeSet<String>> {
        let mut out = BTreeSet::new();
        for a in self.shown_accounts()? {
            out.extend(self.own_addresses(&a.id)?.iter().filter_map(|v| company(&v.trim().to_lowercase())));
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn slot(n: usize, name: &str, address: &str) -> Slot {
        Slot { key: ("a".into(), format!("c{n}")), date: 1_000_000 - n as i64, unread: n.is_multiple_of(2), address: address.into(), name: name.into(), subject: format!("Subject {n}"), preview: String::new(), alone: false, ahead: None }
    }
    fn list(v: &[(&str, &str)]) -> Vec<Slot> {
        v.iter().enumerate().map(|(n, (name, address))| slot(n, name, address)).collect()
    }
    fn folded(v: &[(&str, &str)]) -> Vec<Entry> {
        fold(list(v), &BTreeSet::new(), &[], &[])
    }
    /// Each row as "name×count", or "-" for a conversation of its own.
    fn shape(v: &[Entry]) -> Vec<String> {
        v.iter()
            .map(|e| match e {
                Entry::Thread { .. } => "-".to_owned(),
                Entry::Sender(s) => format!("{}×{}", s.name, s.count.total),
            })
            .collect()
    }

    #[test]
    fn one_message_senders_stay_as_they_are() {
        assert_eq!(shape(&folded(&[("Oak Bank", "a@oakbank.example"), ("Lumen", "b@lumen.example")])), ["-", "-"]);
        assert!(folded(&[]).is_empty());
    }

    #[test]
    fn a_sender_is_one_row_where_its_newest_is() {
        let v = folded(&[("Lumen", "hi@lumen.example"), ("Oak Bank", "a@oakbank.example"), ("Lumen", "hi@lumen.example"), ("Lumen", "hi@lumen.example")]);
        assert_eq!(shape(&v), ["Lumen×3", "-"]);
        let Entry::Sender(s) = &v[0] else { panic!("a sender") };
        assert_eq!((s.newest, s.subject.as_str(), s.count.unread), (1_000_000, "Subject 0", 2));
        assert_eq!(s.members.iter().map(|m| m.key.id.as_str()).collect::<Vec<_>>(), ["c0", "c2", "c3"], "newest first");
    }

    #[test]
    fn what_is_still_to_come_stands_first_and_is_not_among_the_rest() {
        let mut v = list(&[("Lumen", "hi@lumen.example"); 5]);
        (v[1].ahead, v[3].ahead, v[4].ahead) = (Some(Ahead::Coming), Some(Ahead::Day(20_800)), Some(Ahead::Due(20_790)));
        let out = fold(v, &BTreeSet::new(), &[], &[]);
        let [Entry::Sender(s)] = &out[..] else { panic!("one sender") };
        assert_eq!(s.keys().iter().map(|k| k.id.as_str()).collect::<Vec<_>>(), ["c4", "c3", "c1", "c0", "c2"]);
        assert_eq!(s.rest().iter().map(|k| k.id.as_str()).collect::<Vec<_>>(), ["c0", "c2"]);
        assert_eq!((s.next_ahead().map(|c| (c.when, c.subject.as_str())), s.count.total), (Some((Ahead::Due(20_790), "Subject 4")), 5));
        // Its row is where its newest is, and says that one.
        assert_eq!((s.newest, s.subject.as_str()), (1_000_000, "Subject 0"));
    }

    #[test]
    fn a_companys_addresses_are_one_sender() {
        let v = folded(&[("Parcelpath Orders", "orders@parcelpath.com"), ("Parcelpath Shipping", "ship@mail.parcelpath.com"), ("Parcelpath.com", "no-reply@parcelpath.com")]);
        assert_eq!(shape(&v), ["Parcelpath×3"]);
        let Entry::Sender(s) = &v[0] else { panic!("a sender") };
        assert_eq!((s.id.as_str(), s.addresses.len()), ("co:parcelpath.com", 3));
    }

    #[test]
    fn the_same_name_on_the_same_domain_is_one_sender() {
        // The domain is an abbreviation the name never says.
        assert_eq!(shape(&folded(&[("The Harbor Times", "daily@hbtimes.com"), ("The Harbor Times", "news@e.hbtimes.com")])), ["The Harbor Times×2"]);
    }

    #[test]
    fn unrelated_offices_at_one_domain_stay_apart() {
        let v = folded(&[("Registrar", "registrar@college.example"), ("Main Library", "library@college.example"), ("Registrar", "registrar@college.example")]);
        assert_eq!(shape(&v), ["Registrar×2", "-"]);
    }

    #[test]
    fn a_company_that_writes_as_people_is_still_one_sender() {
        let v = folded(&[("Dana Lee", "notifications@github.com"), ("GitHub", "notifications@github.com"), ("Sam Ortiz", "notifications@github.com"), ("GitHub", "noreply@github.com")]);
        assert_eq!(shape(&v), ["GitHub×4"]);
        assert_eq!(shape(&folded(&[("forgeline-bot[bot]", "n@forgeline.example"), ("Forgeline", "n@forgeline.example")])), ["Forgeline×2"]);
        // Never by its own name: called by its domain, not by whoever happened to write last, or as
        // its mail names it.
        assert_eq!(shape(&folded(&[("Dana Lee", "ci@gitlab.com"), ("Sam Ortiz", "ci@gitlab.com")])), ["gitlab.com×2"]);
        assert_eq!(shape(&folded(&[("Hana Sato (Forgeline)", "n@forgeline.example"), ("Priya Raman (Forgeline)", "n@forgeline.example")])), ["Forgeline×2"]);
        // On a service many share, a domain is nobody's name.
        assert_eq!(shape(&folded(&[("Tide Notes", "tide@substack.com"), ("Tide Notes, weekly", "tide@substack.com")])), ["tide@substack.com×2"]);
    }

    #[test]
    fn many_senders_on_one_service_stay_apart() {
        let v = folded(&[("Slow Boats", "slowboats@substack.com"), ("Tide Notes", "tidenotes@substack.com"), ("Slow Boats", "slowboats@substack.com")]);
        assert_eq!(shape(&v), ["Slow Boats×2", "-"]);
        let v = folded(&[("Ana", "ana@gmail.com"), ("Ana", "ana.b@gmail.com")]);
        assert_eq!(shape(&v), ["-", "-"], "a free mail service is nobody's company");
    }

    #[test]
    fn colleagues_are_people_not_a_company() {
        let own = BTreeSet::from(["northwind.com".to_owned()]);
        let v = fold(list(&[("Northwind Ana", "ana@northwind.com"), ("Northwind Bo", "bo@northwind.com")]), &own, &[], &[]);
        assert_eq!(shape(&v), ["-", "-"]);
    }

    #[test]
    fn what_matters_is_never_folded_and_neither_is_who_the_person_unfolded() {
        let mut v = list(&[("Lumen", "hi@lumen.example"), ("Lumen", "hi@lumen.example"), ("Lumen", "hi@lumen.example")]);
        v[1].alone = true;
        let out = fold(v.clone(), &BTreeSet::new(), &[], &[]);
        assert_eq!(shape(&out), ["Lumen×2", "-"]);
        let Entry::Sender(s) = &out[0] else { panic!("a sender") };
        let never = [s.id.clone()];
        assert_eq!(shape(&fold(v, &BTreeSet::new(), &never, &[])), ["-", "-", "-"]);
        // A new name on their mail changes what they're called here, not what the person chose.
        let v = list(&[("Lumen Alerts", "a@lights.example"), ("Lumen", "a@lights.example"), ("Lumen", "a@lights.example")]);
        assert_eq!(shape(&fold(v, &BTreeSet::new(), &["nm:lights.example/lumen".into(), "ad:a@lights.example".into()], &[])), ["-", "-", "-"]);
    }

    #[test]
    fn nothing_is_lost_or_shown_twice() {
        // 3,000 conversations, one sender with 700, and hundreds of one-message senders.
        let mut v: Vec<Slot> = (0..3000).map(|n| if n % 4 == 0 && n < 2800 { slot(n, "Loud Shop", &format!("n{}@loudshop.com", n % 12)) } else if n % 3 == 0 { slot(n, &format!("One {n}"), &format!("x@one{n}.com")) } else { slot(n, &format!("Some {}", n % 40), &format!("s@some{}.com", n % 40)) }).collect();
        v[8].alone = true;
        let total = v.len();
        let unread = v.iter().filter(|s| s.unread).count();
        let keys: BTreeSet<Key2> = v.iter().map(|s| s.key.clone()).collect();
        let out = fold(v.clone(), &BTreeSet::new(), &[], &[]);
        let mut seen: Vec<Key2> = vec![];
        let mut dots = 0;
        for e in &out {
            match e {
                Entry::Thread { key, .. } => {
                    dots += usize::from(v.iter().any(|s| s.key.1 == key.id && s.unread));
                    seen.push((key.account.clone(), key.id.clone()));
                }
                Entry::Sender(s) => {
                    dots += s.count.unread;
                    seen.extend(s.members.iter().map(|m| (m.key.account.clone(), m.key.id.clone())));
                }
            }
        }
        assert_eq!((seen.len(), dots), (total, unread));
        assert_eq!(seen.into_iter().collect::<BTreeSet<_>>(), keys);
        assert!(out.windows(2).all(|w| w[0].date() >= w[1].date()), "newest first");
        assert!(out.iter().any(|e| matches!(e, Entry::Sender(s) if s.name == "Loud Shop" && s.count.total == 699)));
    }

    /// Cleanup calls an address what its row in Updates is called.
    #[test]
    fn one_address_has_one_name_in_cleanup_and_in_the_lists() {
        let at = "notes@forgeline.example";
        for (names, called) in [
            (vec!["Hana Sato (Forgeline)", "Leo Marsh (Forgeline)"], "Forgeline"),
            (vec!["Hana Sato (Forgeline)", "Forgeline"], "Forgeline"),
            (vec!["Pagewell", "Pagewell"], "Pagewell"),
        ] {
            assert_eq!(called_at(at, &names), called, "{names:?}");
        }
        assert_eq!(called_at("dana@gmail.com", &["Dana Lee", "Dana Lee"]), "Dana Lee");
    }

    #[test]
    fn names_with_little_to_go_on() {
        assert!(!says("Philip", "hp.com") && !says("Mitchell Lab", "mit.edu") && !says("Teddy Kim", "ted.com"));
        assert!(says("MIT News", "mit.edu") && says("Bank of Oak", "bankofoak.com") && says("Marlow & Finch", "marlowfinch.example"));
        assert!(says("HP", "hp.com"));
        // No name at all: the address stands in, and two of them have nothing in common.
        assert_eq!(shape(&folded(&[("a@quill.com", "a@quill.com"), ("b@quill.com", "b@quill.com")])), ["-", "-"]);
        assert_eq!(shape(&folded(&[("", ""), ("", "")])), ["-", "-"], "no address, no sender");
    }

    #[test]
    fn later_from_matches_exact_and_subdomains_without_false_suffixes() -> Result<()> {
        let dir = std::env::temp_dir().join(format!("aplos-later-from-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut store = Store::create(&dir, None, true)?;
        store.enable_projection(0)?;
        store.db.execute(
            "INSERT INTO accounts(id,name,kind,identity_name,endpoint,hue,filing,archivable) VALUES('a','A','imap','Me','me@home.test',0.0,'folders',1)",
            [],
        )?;
        for (cid, eid, ep, dt, title, preview) in [
            ("c1", "e1", "billing@oakbank.example", 2000i64, "Paid", "Thanks"),
            ("c2", "e2", "alerts@mail.oakbank.example", 2100, "Subdomain", ""),
            ("c3", "e3", "scam@fakeoakbank.example", 2200, "False suffix", "Nope"),
            ("c4", "e4", "old@oakbank.example", 1000, "At cutoff", "Old"),
        ] {
            store.db.execute(
                "INSERT INTO conversations(a,id,title,last_ms,category,team) VALUES('a',?1,?2,?3,'Updates',0)",
                rusqlite::params![cid, title, dt],
            )?;
            store.db.execute(
                "INSERT INTO entries(a,id,conversation,author,endpoint,date_ms,preview,unread,starred) VALUES('a',?1,?2,'Sender',?3,?4,?5,0,0)",
                rusqlite::params![eid, cid, ep, dt, preview],
            )?;
        }
        store.db.execute("INSERT INTO imap_snippet(a,entry,text) VALUES('a','e2','From snippet')", [])?;
        let domains = BTreeSet::from(["oakbank.example".to_owned(), "mail.oakbank.example".to_owned()]);
        let mut got = store.later_from(&domains, 1000)?;
        got.sort_by(|x, y| (x.date, &x.domain).cmp(&(y.date, &y.domain)));
        assert_eq!(
            got.iter().map(|l| (l.domain.as_str(), l.date, l.preview.as_str())).collect::<Vec<_>>(),
            vec![
                ("oakbank.example", 2000, "Thanks"),
                ("mail.oakbank.example", 2100, "From snippet"),
                ("oakbank.example", 2100, "From snippet"),
            ]
        );
        let _ = std::fs::remove_dir_all(&dir);
        Ok(())
    }
}
