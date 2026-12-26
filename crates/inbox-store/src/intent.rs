//! What a search means: the people and organisations in the mail, matched by name, address or
//! domain as the person types (a word's start, inside a word, or a letter or two off), and how
//! close the person is to each (written to, written back, how often and how lately). Derived in
//! memory from entries, recipients and mail_signals; nothing is stored, so nothing migrates.
use crate::{people::fold, search::ranges, Result, Store};
use rusqlite::params;
use std::collections::hash_map::{DefaultHasher, Entry};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::hash::{Hash, Hasher};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntityKind {
    Person,
    Organisation,
}

/// One person or organisation the words match.
#[derive(Clone, Debug, PartialEq)]
pub struct EntityMatch {
    pub kind: EntityKind,
    /// As shown: a person's display name (their address when they have none); an organisation's
    /// name as its people write it ("ExampleCo"), else its domain.
    pub name: String,
    /// A person's address; an organisation's registrable domain ("example.org"). Lowercase.
    pub address: String,
    /// Byte ranges in `name` matched by a word typed exactly or as its start (none for a word
    /// matched only a typo away or inside a word), sorted and merged.
    pub ranges: Vec<(usize, usize)>,
    /// Conversations with them: from them, or the person's own messages to them.
    pub conversations: usize,
    /// Messages the person has written to them.
    pub written: usize,
    /// Messages from them.
    pub received: usize,
    /// Their newest message, or the person's newest to them, UTC ms.
    pub last_ms: i64,
    /// How well the words match, 0..=1.
    pub quality: f32,
    /// How close the person is to them, 0..=1 (as `Cache::relation`).
    pub relation: f32,
}

/// Every person and organisation the words match (no limit, no grouping), for ranking
/// conversations by whether their senders are who the words name.
#[derive(Clone, Debug, Default)]
pub struct Named {
    /// Lowercase address → match quality (0..=1).
    pub people: HashMap<String, f32>,
    /// Registrable domain → match quality (0..=1).
    pub organisations: HashMap<String, f32>,
}

impl Named {
    /// How well the words name this sender address: its own match, or its organisation's
    /// (by `registrable` domain), whichever is better. None when they don't.
    pub fn quality(&self, address: &str) -> Option<f32> {
        let address = address.trim().to_lowercase();
        let own = self.people.get(&address).copied();
        let org = address.split_once('@').and_then(|(_, domain)| self.organisations.get(&registrable(domain)).copied());
        match (own, org) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (a, b) => a.or(b),
        }
    }
    pub fn is_empty(&self) -> bool {
        self.people.is_empty() && self.organisations.is_empty()
    }
}

/// What `Cache::lookup` found.
#[derive(Clone, Debug, Default)]
pub struct Lookup {
    pub entities: Vec<EntityMatch>,
    pub named: Named,
}

/// One address's side of the index.
struct Person {
    address: String,
    /// Their display name, as the newest message has it; empty until one does.
    name: String,
    /// The registrable domain's organisation, unless it is a free mail service.
    org: Option<usize>,
    written: usize,
    received: usize,
    bulk_received: usize,
    last_written_ms: i64,
    last_received_ms: i64,
    last_ms: i64,
    conversations: HashSet<u64>,
}

impl Person {
    fn new(address: String, org: Option<usize>) -> Self {
        Self { address, name: String::new(), org, written: 0, received: 0, bulk_received: 0, last_written_ms: 0, last_received_ms: 0, last_ms: 0, conversations: HashSet::new() }
    }
    /// The name to show: their display name, or their address when they have none.
    fn display(&self) -> &str {
        if self.name.is_empty() { &self.address } else { &self.name }
    }
}

/// Everyone at one registrable domain (a free mail service's people have none).
struct Organisation {
    domain: String,
    name: String,
    people: Vec<usize>,
    written: usize,
    received: usize,
    bulk_received: usize,
    last_written_ms: i64,
    last_received_ms: i64,
    last_ms: i64,
    conversations: HashSet<u64>,
}

impl Organisation {
    fn new(domain: String) -> Self {
        Self { name: domain.clone(), domain, people: vec![], written: 0, received: 0, bulk_received: 0, last_written_ms: 0, last_received_ms: 0, last_ms: 0, conversations: HashSet::new() }
    }
}

/// A conversation's id: a 64-bit hash of its account and id, so no conversation strings are
/// kept. The separator keeps an account and id from running into one another.
fn conversation_id(a: &str, conversation: &str) -> u64 {
    let mut h = DefaultHasher::new();
    a.hash(&mut h);
    0u8.hash(&mut h);
    conversation.hash(&mut h);
    h.finish()
}

/// Who a token belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Entity {
    Person(usize),
    Organisation(usize),
}

/// How a token matched a piece typed.
#[derive(Clone, Copy, PartialEq, Eq)]
enum MatchKind {
    Exact,
    Start,
    Typo,
    Inside,
}

impl MatchKind {
    /// Whether it marks a word in the name (a word typed whole or as its start).
    fn is_start(self) -> bool {
        matches!(self, Self::Exact | Self::Start)
    }
}

/// One piece's best match on one entity.
#[derive(Clone, Copy)]
struct Best {
    score: f32,
    kind: MatchKind,
    leading: bool,
}

/// The index, kept by the caller between searches (the engine's reader thread) and brought up
/// to date with `refresh` before each search.
#[derive(Default)]
pub struct Cache {
    /// Everyone written to or heard from, by lowercase address.
    people: Vec<Person>,
    by_address: HashMap<String, usize>,
    /// One per registrable domain, except free mail services.
    organisations: Vec<Organisation>,
    by_domain: HashMap<String, usize>,
    /// Each token and the entities it names; the same tokens, sorted, and their lengths.
    tokens: HashMap<String, Vec<(Entity, bool)>>,
    sorted: Vec<String>,
    lens: Vec<u32>,
    /// Each token's characters, for ruling out typos and substrings before comparing them.
    maps: Vec<u128>,
    /// The conversations the person wrote in, by id.
    wrote: HashSet<u64>,
    own: BTreeSet<String>,
    /// The newest entry row folded in, and when the last whole build was.
    last_row: i64,
    built_ms: i64,
    built: bool,
}

impl Cache {
    /// Bring the index up to date with the store before a search: built whole at first use (one
    /// pass over entries with their mail_signals, and the recipients of the person's own sent
    /// messages); afterwards only the messages added since (by row id) are folded in, which costs
    /// nothing when none were. Built whole again when messages were taken away (the newest row id
    /// went down) or the person's own addresses changed.
    pub fn refresh(&mut self, st: &Store, now_ms: i64) -> Result<()> {
        self.sync(st, now_ms)?;
        Ok(())
    }
    /// For an idle moment, off the typing path: build it whole when it never was, or when its
    /// last whole build is 30 minutes old or more (so counts of mail taken away catch up), else
    /// `refresh`. Returns whether it built whole.
    pub fn rebuild_if_old(&mut self, st: &Store, now_ms: i64) -> Result<bool> {
        if self.built && now_ms.saturating_sub(self.built_ms) < 30 * 60 * 1000 {
            return self.sync(st, now_ms);
        }
        let own = st.every_own_address()?;
        let top: i64 = st.db.query_row("SELECT coalesce(max(row_id),0) FROM entries", [], |r| r.get(0))?;
        self.build(st, own, top, now_ms)?;
        Ok(true)
    }
    /// Whether `rebuild_if_old` would throw away and rebuild the index from scratch.
    pub fn needs_full_rebuild(&self, now_ms: i64) -> bool {
        !self.built || now_ms.saturating_sub(self.built_ms) >= 30 * 60 * 1000
    }
    /// Built at least once.
    pub fn ready(&self) -> bool {
        self.built
    }
    /// Who the words name. `words` as typed (folded here), `typing`: the last word is still
    /// being typed, so it also matches as a start. `entities`: those to show, best first, at
    /// most `limit` (an organisation stands for its people where it matches as well as they
    /// do); `named`: every match, for ranking conversations by their senders.
    pub fn lookup(&self, words: &[String], typing: bool, limit: usize, now_ms: i64) -> Lookup {
        let mut pieces: Vec<String> = vec![];
        for word in words {
            for piece in fold(word).split(|c: char| !c.is_alphanumeric()).filter(|p| !p.is_empty()) {
                pieces.push(piece.to_string());
            }
        }
        if pieces.is_empty() {
            return Lookup::default();
        }
        // Only the last piece of the last word is still being typed.
        let typed = typing.then(|| pieces.len() - 1);
        let per: Vec<HashMap<Entity, Best>> = pieces.iter().enumerate().map(|(i, piece)| self.match_piece(piece, typed == Some(i))).collect();
        let mut found: HashMap<Entity, (f32, Vec<String>)> = HashMap::new();
        for (&e, first) in &per[0] {
            let mut quality = first.score;
            let mut exact: Vec<String> = vec![];
            if first.kind.is_start() {
                exact.push(pieces[0].clone());
            }
            let mut every = true;
            for (i, matches) in per.iter().enumerate().skip(1) {
                match matches.get(&e) {
                    Some(best) => {
                        quality += best.score;
                        if best.kind.is_start() {
                            exact.push(pieces[i].clone());
                        }
                    }
                    None => {
                        every = false;
                        break;
                    }
                }
            }
            if every && (!self.bulk_only(e) || first.leading) {
                found.insert(e, (quality / pieces.len() as f32, exact));
            }
        }
        // The pieces as one word too: "example co" finds "exampleco".
        if pieces.len() > 1 {
            let joined = pieces.concat();
            for (&e, best) in &self.match_piece(&joined, typing) {
                if self.bulk_only(e) && !per[0].get(&e).is_some_and(|b| b.leading) {
                    continue;
                }
                if found.get(&e).is_none_or(|(quality, _)| best.score > *quality) {
                    found.insert(e, (best.score, if best.kind.is_start() { vec![joined.clone()] } else { vec![] }));
                }
            }
        }
        let mut named = Named::default();
        for (&e, (quality, _)) in &found {
            match e {
                Entity::Person(i) => {
                    named.people.insert(self.people[i].address.clone(), *quality);
                }
                Entity::Organisation(j) => {
                    named.organisations.insert(self.organisations[j].domain.clone(), *quality);
                }
            }
        }
        let mut entities: Vec<EntityMatch> = Vec::with_capacity(found.len());
        for (&e, (quality, exact)) in &found {
            if *quality < 0.5 {
                continue;
            }
            let matched = match e {
                Entity::Person(i) => {
                    let p = &self.people[i];
                    // An organisation that matches as well as its people stands for them.
                    let stands_in = p.org.is_some_and(|j| named.organisations.get(&self.organisations[j].domain).is_some_and(|q| *q >= *quality - 0.05));
                    if stands_in {
                        continue;
                    }
                    EntityMatch {
                        kind: EntityKind::Person,
                        name: p.display().to_string(),
                        address: p.address.clone(),
                        ranges: ranges(p.display(), exact),
                        conversations: p.conversations.len(),
                        written: p.written,
                        received: p.received,
                        last_ms: p.last_ms,
                        quality: *quality,
                        relation: self.relation(&p.address, now_ms),
                    }
                }
                Entity::Organisation(j) => {
                    let o = &self.organisations[j];
                    EntityMatch {
                        kind: EntityKind::Organisation,
                        name: o.name.clone(),
                        address: o.domain.clone(),
                        ranges: ranges(&o.name, exact),
                        conversations: o.conversations.len(),
                        written: o.written,
                        received: o.received,
                        last_ms: o.last_ms,
                        quality: *quality,
                        relation: self.org_relation(j, now_ms),
                    }
                }
            };
            entities.push(matched);
        }
        entities.sort_by(|a, b| {
            let rank = |m: &EntityMatch| 0.6 * m.quality + 0.4 * m.relation;
            rank(b).total_cmp(&rank(a)).then_with(|| b.last_ms.cmp(&a.last_ms)).then_with(|| a.name.cmp(&b.name))
        });
        entities.truncate(limit);
        Lookup { entities, named }
    }
    /// How close the person is to this sender address, 0..=1: written to (how often, how
    /// lately), written back and forth, and their organisation's closeness (a little less); 0 for
    /// a sender only ever heard from in bulk.
    pub fn relation(&self, address: &str, now_ms: i64) -> f32 {
        let address = address.trim().to_lowercase();
        if let Some(&i) = self.by_address.get(&address) {
            let p = self.person_relation(i, now_ms);
            return match self.people[i].org {
                Some(j) => p.max(0.8 * self.org_relation(j, now_ms)),
                None => p,
            };
        }
        let domain = registrable(address.split_once('@').map_or(address.as_str(), |(_, domain)| domain));
        match self.by_domain.get(&domain) {
            Some(&j) => 0.8 * self.org_relation(j, now_ms),
            None => 0.0,
        }
    }
    /// The person wrote a message in this conversation.
    pub fn wrote_in(&self, a: &str, conversation: &str) -> bool {
        self.wrote.contains(&conversation_id(a, conversation))
    }
    /// The person's own addresses, lowercase, as of the last refresh.
    pub fn own(&self) -> &BTreeSet<String> {
        &self.own
    }

    /// Bring it up to date; whether that meant building it whole.
    fn sync(&mut self, st: &Store, now_ms: i64) -> Result<bool> {
        let own = st.every_own_address()?;
        let top: i64 = st.db.query_row("SELECT coalesce(max(row_id),0) FROM entries", [], |r| r.get(0))?;
        if self.built && own == self.own && top >= self.last_row {
            if top > self.last_row {
                let seen = self.fold_in(st, self.last_row)?;
                self.reindex();
                self.last_row = seen.max(top);
            }
            return Ok(false);
        }
        self.build(st, own, top, now_ms)?;
        Ok(true)
    }
    /// Throw the index away and fold in every message.
    fn build(&mut self, st: &Store, own: BTreeSet<String>, top: i64, now_ms: i64) -> Result<()> {
        *self = Cache { own, ..Cache::default() };
        let seen = self.fold_in(st, 0)?;
        self.reindex();
        self.last_row = seen.max(top);
        self.built_ms = now_ms;
        self.built = true;
        Ok(())
    }
    /// Fold in every message whose row is above `after`; returns the highest row read.
    fn fold_in(&mut self, st: &Store, after: i64) -> Result<i64> {
        let signals: bool = st.db.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='mail_signals')", [], |r| r.get(0))?;
        let (join, bits) = if signals {
            ("LEFT JOIN mail_signals s ON (s.a,s.entry)=(e.a,e.id)", "coalesce(s.bits,0)")
        } else {
            ("", "0")
        };
        let sql = format!(
            "SELECT e.row_id,e.a,e.id,e.conversation,lower(trim(e.endpoint)),e.author,e.date_ms,{bits}
             FROM entries e {join}
             WHERE e.row_id>?1 AND e.a IN(SELECT id FROM accounts WHERE kind!='synthetic' OR NOT EXISTS(SELECT 1 FROM accounts WHERE kind!='synthetic'))"
        );
        let mut draft = st.db.prepare("SELECT EXISTS(SELECT 1 FROM memberships m JOIN collections c ON (c.a,c.id)=(m.a,m.box) WHERE (m.a,m.entry)=(?1,?2) AND c.role='drafts')")?;
        let mut recipients = st.db.prepare("SELECT lower(trim(endpoint)),name FROM recipients WHERE a=?1 AND entry=?2 AND endpoint IS NOT NULL")?;
        let mut q = st.db.prepare(&sql)?;
        let rows = q.query_map([after], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?, r.get::<_, Option<String>>(4)?, r.get::<_, String>(5)?, r.get::<_, i64>(6)?, r.get::<_, i64>(7)?))
        })?;
        let mut seen = after;
        for row in rows {
            let (row_id, a, id, conversation, endpoint, author, date_ms, bits) = row?;
            seen = seen.max(row_id);
            let Some(endpoint) = endpoint.filter(|e| e.contains('@')) else { continue };
            if self.own.contains(&endpoint) {
                // The person's own message; a draft never went.
                if draft.query_row(params![a, id], |r| r.get::<_, bool>(0))? {
                    continue;
                }
                let cid = conversation_id(&a, &conversation);
                self.wrote.insert(cid);
                let mut sent: HashSet<String> = HashSet::new();
                for (address, name) in recipients.query_map(params![a, id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?.collect::<rusqlite::Result<Vec<_>>>()? {
                    if address.is_empty() || !address.contains('@') || self.own.contains(&address) || !sent.insert(address.clone()) {
                        continue;
                    }
                    self.wrote_to(&address, cid, date_ms, &name);
                }
            } else {
                let cid = conversation_id(&a, &conversation);
                let bulk = bits & 46 != 0;
                self.heard_from(&endpoint, cid, date_ms, &author, bulk);
            }
        }
        Ok(seen)
    }
    /// One message the person wrote to `address`.
    fn wrote_to(&mut self, address: &str, conversation: u64, date_ms: i64, name: &str) {
        let i = self.person(address);
        let p = &mut self.people[i];
        p.written += 1;
        p.conversations.insert(conversation);
        p.last_written_ms = p.last_written_ms.max(date_ms);
        p.last_ms = p.last_ms.max(date_ms);
        if p.name.is_empty() && meaningful(name, address) {
            p.name = name.trim().to_string();
        }
        if let Some(j) = p.org {
            let o = &mut self.organisations[j];
            o.written += 1;
            o.conversations.insert(conversation);
            o.last_written_ms = o.last_written_ms.max(date_ms);
            o.last_ms = o.last_ms.max(date_ms);
        }
    }
    /// One message from `address`.
    fn heard_from(&mut self, address: &str, conversation: u64, date_ms: i64, author: &str, bulk: bool) {
        let i = self.person(address);
        let p = &mut self.people[i];
        p.received += 1;
        if bulk {
            p.bulk_received += 1;
        }
        p.conversations.insert(conversation);
        // The newest author names them.
        if date_ms >= p.last_received_ms && meaningful(author, address) {
            p.name = author.trim().to_string();
        }
        p.last_received_ms = p.last_received_ms.max(date_ms);
        p.last_ms = p.last_ms.max(date_ms);
        if let Some(j) = p.org {
            let o = &mut self.organisations[j];
            o.received += 1;
            if bulk {
                o.bulk_received += 1;
            }
            o.conversations.insert(conversation);
            o.last_received_ms = o.last_received_ms.max(date_ms);
            o.last_ms = o.last_ms.max(date_ms);
        }
    }
    /// The address's person, made with its organisation when it is new.
    fn person(&mut self, address: &str) -> usize {
        if let Some(&i) = self.by_address.get(address) {
            return i;
        }
        let org = address.split_once('@').map(|(_, domain)| domain).filter(|domain| !free_mail(domain)).map(|domain| self.organisation(registrable(domain)));
        let i = self.people.len();
        if let Some(j) = org {
            self.organisations[j].people.push(i);
        }
        self.by_address.insert(address.to_string(), i);
        self.people.push(Person::new(address.to_string(), org));
        i
    }
    fn organisation(&mut self, domain: String) -> usize {
        if let Some(&j) = self.by_domain.get(&domain) {
            return j;
        }
        let j = self.organisations.len();
        self.by_domain.insert(domain.clone(), j);
        self.organisations.push(Organisation::new(domain));
        j
    }
    /// Rebuild the token index, and the organisations' names it matches on.
    fn reindex(&mut self) {
        for j in 0..self.organisations.len() {
            let domain = self.organisations[j].domain.clone();
            let label = fold(domain.split('.').next().unwrap_or(&domain));
            let mut words: BTreeMap<String, usize> = BTreeMap::new();
            for &i in &self.organisations[j].people {
                let Some(word) = self.people[i].name.split(|c: char| !c.is_alphanumeric()).find(|w| !w.is_empty()) else { continue };
                if fold(word) == label {
                    *words.entry(word.to_string()).or_insert(0) += 1;
                }
            }
            let name = words.into_iter().max_by_key(|(_, n)| *n).map_or(domain, |(word, _)| word);
            self.organisations[j].name = name;
        }
        let mut tokens: HashMap<String, Vec<(Entity, bool)>> = HashMap::new();
        for (i, p) in self.people.iter().enumerate() {
            for (token, leading) in person_tokens(p) {
                tokens.entry(token).or_default().push((Entity::Person(i), leading));
            }
        }
        for (j, o) in self.organisations.iter().enumerate() {
            for (token, leading) in organisation_tokens(o) {
                tokens.entry(token).or_default().push((Entity::Organisation(j), leading));
            }
        }
        self.sorted = tokens.keys().cloned().collect();
        self.sorted.sort_unstable();
        self.lens = self.sorted.iter().map(|t| t.chars().count() as u32).collect();
        self.maps = self.sorted.iter().map(|t| set_of(t)).collect();
        self.tokens = tokens;
    }
    /// One piece's best match on every entity it can name.
    fn match_piece(&self, w: &str, typed: bool) -> HashMap<Entity, Best> {
        let mut found: HashMap<Entity, Best> = HashMap::new();
        let n = w.chars().count();
        if let Some(list) = self.tokens.get(w) {
            for &(e, leading) in list {
                offer(&mut found, e, 1.0, MatchKind::Exact, leading);
            }
        }
        if n >= 2 {
            let start = self.sorted.partition_point(|t| t.as_str() < w);
            for k in start..self.sorted.len() {
                let t = &self.sorted[k];
                if !t.starts_with(w) {
                    break;
                }
                let score = 0.7 + 0.3 * n as f32 / self.lens[k] as f32;
                if let Some(list) = self.tokens.get(t) {
                    for &(e, leading) in list {
                        offer(&mut found, e, score, MatchKind::Start, leading);
                    }
                }
            }
        }
        let max = typos(n);
        if n >= 3 || typed && n >= 2 {
            // One distance table per token, its last row read for the token's whole length and
            // for the three starts a word being typed is compared to. A character of the piece
            // missing from the token costs an edit, so more than `max` of them rule it out.
            let a: Vec<char> = w.chars().collect();
            let piece = set_of(w);
            let filter = w.is_ascii();
            let width = n + max + 2;
            let mut b = vec![' '; width];
            let mut prev2 = vec![0usize; width];
            let mut prev = vec![0usize; width];
            let mut cur = vec![0usize; width];
            for (k, t) in self.sorted.iter().enumerate() {
                let len = self.lens[k] as usize;
                // Too short to be the piece or its start, even a typo away; longer may hold it.
                if len + max + 1 < n || t.starts_with(w) {
                    continue;
                }
                let token = self.maps[k];
                let typo = max > 0 && len + max >= n && len <= n + max;
                // A token without all the piece's characters can hold it inside, but is never
                // close enough to be a typo of it or its start.
                if (typo || typed) && filter && (piece & !token).count_ones() as usize > max {
                    continue;
                }
                let mut best: Option<(f32, MatchKind)> = None;
                // A typo is looked for after the first letter, as the index's own near spellings
                // are (term_variants): a table for every token took 2 to 4 ms at 40,000 tokens.
                if (typo || typed) && t.starts_with(a[0]) {
                    let m = if typo { len } else { len.min(n + 1) };
                    for (j, c) in t.chars().take(m).enumerate() {
                        b[j] = c;
                    }
                    for (j, value) in prev.iter_mut().enumerate().take(m + 1) {
                        *value = j;
                    }
                    for i in 1..=n {
                        cur[0] = i;
                        for j in 1..=m {
                            let cost = usize::from(a[i - 1] != b[j - 1]);
                            let mut d = (prev[j - 1] + cost).min(prev[j] + 1).min(cur[j - 1] + 1);
                            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                                d = d.min(prev2[j - 2] + 1);
                            }
                            cur[j] = d;
                        }
                        std::mem::swap(&mut prev2, &mut prev);
                        std::mem::swap(&mut prev, &mut cur);
                    }
                    if typo && (1..=max).contains(&prev[m]) {
                        keep(&mut best, 0.75 - 0.15 * (prev[m] - 1) as f32, MatchKind::Typo);
                    }
                    if typed {
                        for k in [n - 1, n, n + 1] {
                            let j = k.min(len);
                            if j <= m && prev[j] <= max {
                                keep(&mut best, 0.65, MatchKind::Typo);
                            }
                        }
                    }
                }
                if n >= 3 && token & piece == piece && inside(t, w) {
                    keep(&mut best, 0.5, MatchKind::Inside);
                }
                if let (Some((score, kind)), Some(list)) = (best, self.tokens.get(t)) {
                    for &(e, leading) in list {
                        offer(&mut found, e, score, kind, leading);
                    }
                }
            }
        }
        found
    }
    /// Every message from them was bulk, and none to them.
    fn bulk_only(&self, e: Entity) -> bool {
        match e {
            Entity::Person(i) => {
                let p = &self.people[i];
                p.written == 0 && p.received == p.bulk_received
            }
            Entity::Organisation(j) => {
                let o = &self.organisations[j];
                o.written == 0 && o.received == o.bulk_received
            }
        }
    }
    fn person_relation(&self, i: usize, now_ms: i64) -> f32 {
        let p = &self.people[i];
        closeness(p.written, p.received, p.bulk_received, p.last_written_ms, p.last_received_ms, now_ms)
    }
    fn org_relation(&self, j: usize, now_ms: i64) -> f32 {
        let o = &self.organisations[j];
        closeness(o.written, o.received, o.bulk_received, o.last_written_ms, o.last_received_ms, now_ms)
    }
}

/// Keep the best score one entity's tokens give a piece, and how it matched.
fn offer(found: &mut HashMap<Entity, Best>, e: Entity, score: f32, kind: MatchKind, leading: bool) {
    match found.get_mut(&e) {
        Some(best) => {
            if score > best.score {
                *best = Best { score, kind, leading };
            } else if score == best.score {
                best.leading |= leading;
                if kind.is_start() && !best.kind.is_start() {
                    best.kind = kind;
                }
            }
        }
        None => {
            found.insert(e, Best { score, kind, leading });
        }
    }
}

/// Keep the better of one piece's matches on a token.
fn keep(best: &mut Option<(f32, MatchKind)>, score: f32, kind: MatchKind) {
    if best.is_none_or(|(b, _)| score > b) {
        *best = Some((score, kind));
    }
}

/// How close the person is to a correspondent, or to an organisation by its sums: written to
/// (how often and how lately), written back, and heard from outside bulk.
fn closeness(written: usize, received: usize, bulk: usize, last_written_ms: i64, last_received_ms: i64, now_ms: i64) -> f32 {
    let recency = |ms: i64| 1.0 / (1.0 + (now_ms - ms).max(0) as f32 / 86_400_000.0 / 90.0);
    if written > 0 {
        (0.45 + 0.25 * ((1.0 + written as f32).ln() / 20f32.ln()).min(1.0) + 0.2 * recency(last_written_ms) + if received > 0 { 0.1 } else { 0.0 }).min(1.0)
    } else {
        let n = received.saturating_sub(bulk);
        0.25 * ((1.0 + n as f32).ln() / 20f32.ln()).min(1.0) * (0.5 + 0.5 * recency(last_received_ms))
    }
}

/// A display name worth showing: not blank, and not the address itself.
fn meaningful(name: &str, address: &str) -> bool {
    let name = name.trim();
    !name.is_empty() && !name.eq_ignore_ascii_case(address)
}

/// A word's camelCase pieces: "ExampleCo" → "Example", "Co".
fn camel(word: &str) -> Vec<&str> {
    let mut out = vec![];
    let mut start = 0;
    let chars: Vec<(usize, char)> = word.char_indices().collect();
    for i in 1..chars.len() {
        let prev = chars[i - 1].1;
        let c = chars[i].1;
        if (prev.is_lowercase() && c.is_uppercase()) || (prev.is_uppercase() && c.is_uppercase() && chars.get(i + 1).is_some_and(|(_, next)| next.is_lowercase())) {
            out.push(&word[start..chars[i].0]);
            start = chars[i].0;
        }
    }
    out.push(&word[start..]);
    out
}

/// Everything a person is matched by: their name's words and camelCase pieces, their address's
/// local parts, and their domain's first label, marked leading.
fn person_tokens(p: &Person) -> Vec<(String, bool)> {
    let mut tokens: BTreeMap<String, bool> = BTreeMap::new();
    if !p.name.is_empty() {
        for (n, word) in p.name.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).enumerate() {
            *tokens.entry(fold(word)).or_insert(false) |= n == 0;
            for (i, piece) in camel(word).into_iter().enumerate() {
                *tokens.entry(fold(piece)).or_insert(false) |= n == 0 && i == 0;
            }
        }
    }
    if let Some((local, domain)) = p.address.split_once('@') {
        for part in local.split(['.', '_', '-', '+']).filter(|s| !s.is_empty()) {
            tokens.entry(fold(part)).or_insert(false);
        }
        let domain = registrable(domain);
        if let Some(label) = domain.split('.').next().filter(|l| !l.is_empty()) {
            *tokens.entry(fold(label)).or_insert(false) |= true;
        }
    }
    tokens.into_iter().collect()
}

/// Everything an organisation is matched by: its domain's first label (leading), and its name's
/// words and camelCase pieces when the name is not the domain.
fn organisation_tokens(o: &Organisation) -> Vec<(String, bool)> {
    let mut tokens: BTreeMap<String, bool> = BTreeMap::new();
    if let Some(label) = o.domain.split('.').next().filter(|l| !l.is_empty()) {
        *tokens.entry(fold(label)).or_insert(false) |= true;
    }
    if o.name != o.domain {
        for word in o.name.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()) {
            tokens.entry(fold(word)).or_insert(false);
            for piece in camel(word) {
                tokens.entry(fold(piece)).or_insert(false);
            }
        }
    }
    tokens.into_iter().collect()
}

/// A token's first `k` characters.
fn prefix_of(t: &str, k: usize) -> &str {
    match t.char_indices().nth(k) {
        Some((i, _)) => &t[..i],
        None => t,
    }
}

/// The characters of a word, one bit each (its bytes under 128; other words' bytes are only a
/// filter for their ASCII characters).
fn set_of(word: &str) -> u128 {
    let mut set = 0u128;
    for b in word.bytes().filter(|b| *b < 128) {
        set |= 1 << b;
    }
    set
}

/// Whether `w` is inside `t` but not at its start.
fn inside(t: &str, w: &str) -> bool {
    if t.len() <= w.len() {
        return false;
    }
    if t.is_ascii() {
        let needle = w.as_bytes();
        t.as_bytes()[1..].windows(needle.len()).any(|s| s == needle)
    } else {
        t.find(w).is_some_and(|pos| pos > 0)
    }
}

/// Edit distance between two words (insertions, deletions, substitutions, and two neighbours
/// swapped counted as one), compared by character, if it is at most `max`; None when it's more.
pub fn distance(a: &str, b: &str, max: usize) -> Option<usize> {
    if a.is_ascii() && b.is_ascii() {
        return distance_bytes(a.as_bytes(), b.as_bytes(), max);
    }
    let mut a_buf = ['\0'; 64];
    let mut b_buf = ['\0'; 64];
    let mut a_vec = Vec::new();
    let mut b_vec = Vec::new();
    let a_slice: &[char] = if a.len() <= 64 {
        let mut n = 0;
        for c in a.chars() {
            a_buf[n] = c;
            n += 1;
        }
        &a_buf[..n]
    } else {
        a_vec.extend(a.chars());
        &a_vec
    };
    let b_slice: &[char] = if b.len() <= 64 {
        let mut n = 0;
        for c in b.chars() {
            b_buf[n] = c;
            n += 1;
        }
        &b_buf[..n]
    } else {
        b_vec.extend(b.chars());
        &b_vec
    };
    distance_slice(a_slice, b_slice, max)
}

fn distance_bytes(a: &[u8], b: &[u8], max: usize) -> Option<usize> {
    if a.len().abs_diff(b.len()) > max {
        return None;
    }
    // Lower bound: each edit eliminates at most one distinct character from a\b and one from b\a.
    let mut ma = 0u128;
    for &c in a {
        ma |= 1u128 << c;
    }
    let mut mb = 0u128;
    for &c in b {
        mb |= 1u128 << c;
    }
    if ((ma & !mb).count_ones() as usize).max((mb & !ma).count_ones() as usize) > max {
        return None;
    }
    distance_slice(a, b, max)
}

fn distance_slice<T: Eq>(a: &[T], b: &[T], max: usize) -> Option<usize> {
    if a.len().abs_diff(b.len()) > max {
        return None;
    }
    let m = b.len();
    if m < 64 {
        let mut prev2 = [0usize; 64];
        let mut prev = [0usize; 64];
        let mut cur = [0usize; 64];
        for (j, slot) in prev.iter_mut().enumerate().take(m + 1) {
            *slot = j;
        }
        let mut prev_min = 0usize;
        for i in 1..=a.len() {
            cur[0] = i;
            let mut cur_min = i;
            for j in 1..=m {
                let cost = usize::from(a[i - 1] != b[j - 1]);
                let mut d = (prev[j - 1] + cost).min(prev[j] + 1).min(cur[j - 1] + 1);
                if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                    d = d.min(prev2[j - 2] + 1);
                }
                cur[j] = d;
                if d < cur_min {
                    cur_min = d;
                }
            }
            if cur_min > max && prev_min >= max {
                return None;
            }
            prev2[..=m].copy_from_slice(&prev[..=m]);
            prev[..=m].copy_from_slice(&cur[..=m]);
            prev_min = cur_min;
        }
        let d = prev[m];
        return (d <= max).then_some(d);
    }
    let mut prev2: Vec<usize> = vec![0; m + 1];
    let mut prev: Vec<usize> = (0..=m).collect();
    let mut cur: Vec<usize> = vec![0; m + 1];
    let mut prev_min = 0usize;
    for i in 1..=a.len() {
        cur[0] = i;
        let mut cur_min = i;
        for j in 1..=m {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            let mut d = (prev[j - 1] + cost).min(prev[j] + 1).min(cur[j - 1] + 1);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                d = d.min(prev2[j - 2] + 1);
            }
            cur[j] = d;
            if d < cur_min {
                cur_min = d;
            }
        }
        // Every later cell grows from this row, or from the one before it by a swap (one more):
        // past max in this row and at max or more in that one, the distance can only be more.
        if cur_min > max && prev_min >= max {
            return None;
        }
        std::mem::swap(&mut prev2, &mut prev);
        std::mem::swap(&mut prev, &mut cur);
        prev_min = cur_min;
    }
    let d = prev[m];
    (d <= max).then_some(d)
}

/// The typos allowed in a word of this many characters: none under 4, one up to 7, two from 8.
pub fn typos(chars: usize) -> usize {
    match chars {
        0..=3 => 0,
        4..=7 => 1,
        _ => 2,
    }
}

/// A word's stem, for matching its other forms: common English endings taken off ("invoices",
/// "invoiced", "invoicing" → "invoic"; "shipping" → "ship"; "replies" → "repli"), never shorter
/// than 3 characters. Folded, lowercase input; other words come back as they are.
pub fn stem(word: &str) -> String {
    if !word.chars().all(|c| c.is_ascii_alphabetic()) {
        return word.to_string();
    }
    let vowel = |c: char| matches!(c, 'a' | 'e' | 'i' | 'o' | 'u' | 'y');
    let mut s = word.to_string();
    if s.ends_with("sses") && s.len() >= 5 {
        s.truncate(s.len() - 2);
    }
    if s.ends_with("ies") && s.len() >= 5 {
        s.truncate(s.len() - 2);
    }
    if s.ends_with("es") && s.len() >= 5 {
        let before = s[..s.len() - 2].chars().next_back();
        if matches!(before, Some('x' | 'z' | 's')) || s.ends_with("ches") || s.ends_with("shes") {
            s.truncate(s.len() - 2);
        }
    }
    if s.ends_with('s') && s.len() >= 4 && !s.ends_with("ss") && !s.ends_with("us") && !s.ends_with("is") {
        s.truncate(s.len() - 1);
    }
    for end in ["ing", "ed"] {
        if s.ends_with(end) && s.len() >= end.len() + 3 && s[..s.len() - end.len()].chars().any(vowel) {
            s.truncate(s.len() - end.len());
            let doubled = {
                let mut last = s.chars().rev();
                matches!((last.next(), last.next()), (Some(a), Some(b)) if a == b && !vowel(a) && !matches!(a, 'l' | 's' | 'z'))
            };
            if doubled && s.len() >= 4 {
                s.pop();
            }
            break;
        }
    }
    if s.len() >= 3 && s.ends_with('y') && s[..s.len() - 1].chars().next_back().is_some_and(|c| c.is_ascii_alphabetic() && !vowel(c)) {
        s.pop();
        s.push('i');
    }
    if s.ends_with('e') && s.len() >= 4 {
        s.pop();
    }
    s
}

/// A domain's registrable part, lowercase: "mail.example.org" → "example.org"; under a
/// two-letter country code with a generic second level ("co", "com", "org", "net", "ac", "gov",
/// "edu", "ne", "or"), three labels: "shop.example.co.uk" → "example.co.uk".
pub fn registrable(domain: &str) -> String {
    let domain = domain.trim().trim_end_matches('.').to_lowercase();
    let labels: Vec<&str> = domain.split('.').filter(|l| !l.is_empty()).collect();
    if labels.len() <= 2 {
        return labels.join(".");
    }
    let cc = labels[labels.len() - 1];
    let second = labels[labels.len() - 2];
    let country = cc.chars().count() == 2 && cc.chars().all(|c| c.is_ascii_alphabetic());
    let keep = if country && ["co", "com", "org", "net", "ac", "gov", "edu", "ne", "or"].contains(&second) { 3 } else { 2 };
    labels[labels.len().saturating_sub(keep)..].join(".")
}

/// A free mail service's domain (gmail.com, icloud.com, outlook.com…): its people are no
/// organisation.
pub fn free_mail(domain: &str) -> bool {
    const FREE: &[&str] = &[
        "gmail.com", "googlemail.com", "icloud.com", "me.com", "mac.com", "outlook.com", "hotmail.com", "hotmail.co.uk", "live.com", "msn.com", "yahoo.com", "ymail.com",
        "aol.com", "proton.me", "protonmail.com", "pm.me", "fastmail.com", "hey.com", "gmx.com", "gmx.de", "gmx.net", "web.de", "yandex.ru", "yandex.com", "mail.ru",
        "qq.com", "163.com", "126.com", "zoho.com", "tutanota.com", "tuta.io", "mail.com", "comcast.net", "att.net", "verizon.net", "sbcglobal.net", "privaterelay.appleid.com",
        "appleid.com",
    ];
    let domain = domain.trim().trim_end_matches('.').to_lowercase();
    FREE.contains(&domain.as_str()) || FREE.contains(&registrable(&domain).as_str())
}

/// How a word in the index relates to a word typed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Variant {
    /// Shares its stem ("invoices" for "invoice").
    Stem,
    /// A typo or two away (`typos`), or, for a word being typed, its start is.
    Typo,
}

impl Store {
    /// Words in the search index near a typed word (folded, lowercase, 4 characters or more):
    /// those sharing its stem; and, when the word itself (with `prefix`, as a start) is in fewer
    /// than 3 messages, those a typo or two away (with `prefix`: whose start is). At most 8, the
    /// ones in most messages first, never the word itself. Empty for shorter words.
    pub fn term_variants(&self, word: &str, prefix: bool) -> Result<Vec<(String, Variant)>> {
        let word = fold(word);
        let n = word.chars().count();
        if n < 4 {
            return Ok(vec![]);
        }
        if !self.db.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='mail_fts')", [], |r| r.get::<_, bool>(0))? {
            return Ok(vec![]);
        }
        self.db.execute_batch("CREATE VIRTUAL TABLE IF NOT EXISTS temp.search_vocab USING fts5vocab(main, mail_fts, 'row')")?;
        let mut found: Vec<(String, Variant, i64)> = vec![];
        let s = stem(&word);
        if s.chars().count() >= 3 {
            let upper = format!("{s}\u{10ffff}");
            let mut q = self.db.prepare_cached("SELECT term, doc FROM temp.search_vocab WHERE term>=?1 AND term<?2 ORDER BY term LIMIT 500")?;
            for row in q.query_map(params![s, upper], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))? {
                let (term, doc) = row?;
                if term != word && stem(&term) == s {
                    found.push((term, Variant::Stem, doc));
                }
            }
        }
        let rare: bool = self
            .db
            .prepare_cached("SELECT count(*) FROM (SELECT 1 FROM mail_fts WHERE mail_fts MATCH ?1 LIMIT 3)")?
            .query_row([format!("\"{}\"{}", word.replace('"', ""), if prefix { "*" } else { "" })], |r| r.get::<_, usize>(0))?
            < 3;
        if rare {
            let first = word.chars().next().unwrap_or(' ');
            let upper = format!("{first}\u{10ffff}");
            let max_typos = typos(n);
            let mut q = self.db.prepare_cached("SELECT term, doc FROM temp.search_vocab WHERE term>=?1 AND term<?2 ORDER BY term LIMIT 20000")?;
            for row in q.query_map(params![first.to_string(), upper], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))? {
                let (term, doc) = row?;
                if term == word {
                    continue;
                }
                let near = if prefix {
                    !term.starts_with(word.as_str())
                        && (n - 1..=n + 1).any(|k| {
                            let pref = if term.is_ascii() { &term[..k.min(term.len())] } else { prefix_of(&term, k) };
                            distance(&word, pref, max_typos).is_some()
                        })
                } else {
                    distance(&word, &term, max_typos).is_some_and(|d| d >= 1)
                };
                if near {
                    found.push((term, Variant::Typo, doc));
                }
            }
        }
        // A term found both ways is the stem's, and counted once.
        let mut merged: HashMap<String, (Variant, i64)> = HashMap::new();
        for (term, variant, doc) in found {
            match merged.entry(term) {
                Entry::Occupied(mut e) => {
                    let seen = e.get_mut();
                    if variant == Variant::Stem {
                        seen.0 = Variant::Stem;
                    }
                    seen.1 = seen.1.max(doc);
                }
                Entry::Vacant(e) => {
                    e.insert((variant, doc));
                }
            }
        }
        let mut out: Vec<(String, Variant, i64)> = merged.into_iter().map(|(term, (variant, doc))| (term, variant, doc)).collect();
        out.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| a.0.cmp(&b.0)));
        out.truncate(8);
        Ok(out.into_iter().map(|(term, variant, _)| (term, variant)).collect())
    }
}

#[cfg(test)]
mod distance_tests {
    use super::distance;

    fn reference_distance(a: &str, b: &str, max: usize) -> Option<usize> {
        let a: Vec<char> = a.chars().collect();
        let b: Vec<char> = b.chars().collect();
        if a.len().abs_diff(b.len()) > max {
            return None;
        }
        let m = b.len();
        let mut prev2: Vec<usize> = vec![];
        let mut prev: Vec<usize> = (0..=m).collect();
        for i in 1..=a.len() {
            let mut cur = vec![0; m + 1];
            cur[0] = i;
            for j in 1..=m {
                let cost = usize::from(a[i - 1] != b[j - 1]);
                let mut d = (prev[j - 1] + cost).min(prev[j] + 1).min(cur[j - 1] + 1);
                if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                    d = d.min(prev2[j - 2] + 1);
                }
                cur[j] = d;
            }
            if cur.iter().min().is_some_and(|&v| v > max) && prev.iter().min().is_some_and(|&v| v >= max) {
                return None;
            }
            prev2 = std::mem::replace(&mut prev, cur);
        }
        let d = prev[m];
        (d <= max).then_some(d)
    }

    #[test]
    fn fast_distance_matches_reference() {
        let words = [
            "", "a", "ab", "ba", "abc", "acb", "axc", "invoice", "invoiec", "invoce", "invoices",
            "café", "cafe", "cafè", "naïve", "東京", "京都",
            "abcdefghijklmnopqrstuvwxyz0123456789abcdefghijklmnopqrstuvwxyz0123456789",
            "abcdefghijklmnopqrstuvwxyz0123456789abcdefghijklmnopqrstuvwxyz0123456798",
        ];
        for a in words {
            for b in words {
                for max in 0..=3 {
                    assert_eq!(distance(a, b, max), reference_distance(a, b, max), "({a:?}, {b:?}, {max})");
                }
            }
        }
    }
}
