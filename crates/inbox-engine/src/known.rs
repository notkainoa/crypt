//! What a question gets where no AI answers it: what Aplos has recognised in the emails found (a bill, a
//! parcel, a flight, a booking, a sign-in code), said as a fact with its email, when the question asks for
//! that kind. Never a sentence picked out of an email, and never a guess between two: each is said.
use crate::ai::heuristic::{ThreadSnapshot, snapshot_thread};
use inbox_api::know::text as know_text;
use inbox_api::{AiProviderId, HeroBookingKind, HeroFact, HeroPackageStage, HeroTotalKind, HeroWall, Key, KeySource, LocalClock};
use inbox_store::Store;
use std::collections::{BTreeSet, HashMap};

/// How many emails are looked at for facts, and how many facts are said at most.
pub(crate) const LOOKED_AT: usize = 8;
const FACTS: usize = 4;
/// Newer live conversations checked per sender when looking for a receipt/cancellation that settles an invoice.
const SETTLE_LIMIT: usize = 4;
/// Total extra thread snapshots allowed per `facts()` call when checking invoice settlement.
const EXTRA_SNAPS: usize = 8;
/// The longest a name or a place of the mail's is in one, in characters.
const LONGEST: usize = 80;
const DAY: i64 = 86_400_000;

/// What a question asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Code,
    Bill,
    Parcel,
    Flight,
    Booking,
}

/// The words that ask for each kind, and more that can stand in such a question and name nothing.
const KINDS: [(Kind, &[&str], &[&str]); 5] = [
    (Kind::Code, &["code", "codes", "otp", "passcode"], &["login", "log", "sign", "signin", "verification", "security"]),
    (
        Kind::Bill,
        &["bill", "bills", "invoice", "invoices", "due", "owe", "owes", "owed", "pay", "pays", "paid", "paying", "payment", "payments", "cost", "costs", "price", "charge", "charged", "receipt", "receipts", "refund", "refunds", "refunded"],
        &["amount", "total", "number", "reference", "open"],
    ),
    (
        Kind::Parcel,
        &["package", "packages", "parcel", "parcels", "tracking", "track", "shipment", "shipped", "ship", "delivery", "delivered", "deliver"],
        &["order", "orders", "ordered", "arrive", "arrives", "arrived", "arriving", "coming", "number", "status", "carrier", "now"],
    ),
    (Kind::Flight, &["flight", "flights", "fly", "flying", "plane"], &["leave", "leaves", "depart", "departs", "land", "lands", "arrive", "arrives", "number", "confirmation", "booking"]),
    (
        Kind::Booking,
        &["appointment", "appointments", "booking", "bookings", "booked", "reservation", "reservations", "reserved", "hotel", "restaurant", "table"],
        &["start", "starts", "begin", "begins", "confirmation", "number", "address", "place"],
    ),
];
/// Words that name nothing: the newest is said first, and the others only ask.
const NO_NAME: &[&str] = &["last", "latest", "recent", "current", "whats", "wheres", "whens", "hows", "show", "find", "give", "see", "need", "want", "details"];

/// Words for days that have to be understood.
const TIMES: &[&str] = &[
    "today", "tonight", "tomorrow", "yesterday", "week", "weeks", "weekend", "month", "months", "year", "years", "days", "monday", "tuesday", "wednesday", "thursday", "friday", "saturday", "sunday", "january",
    "february", "march", "april", "may", "june", "july", "august", "september", "october", "november", "december", "jan", "feb", "mar", "apr", "jun", "jul", "aug", "sep", "sept", "oct", "nov", "dec",
];
/// Words beside a named day that turn it into a range or another day ("past today", "until tomorrow").
const AROUND: &[&str] = &[
    "after", "before", "since", "until", "till", "by", "from", "between", "past", "through", "thru", "within", "beyond", "during", "throughout", "around", "ago", "earlier", "later", "except", "not", "or",
];
/// A question for what is not so gets no fact: "which bills haven't I paid" isn't after the receipts.
const NOT: &[&str] = &[
    "not", "no", "never", "none", "without", "except",
    "isn", "aren", "wasn", "weren", "don", "doesn", "didn", "haven", "hasn", "hadn", "won", "couldn", "wouldn", "shouldn", "mustn", "needn", "ain",
    "isnt", "arent", "wasnt", "werent", "dont", "doesnt", "didnt", "havent", "hasnt", "hadnt", "cant", "cannot", "wont", "couldnt", "wouldnt", "shouldnt", "mustnt", "neednt", "aint",
    "unpaid", "unshipped", "undelivered",
    "nicht", "kein", "keine", "keinen", "keiner", "pas", "jamais", "aucun", "aucune", "nunca", "ningun", "ninguno", "ninguna", "non", "niet", "geen", "inte", "ikke", "nie",
];
/// Beside the days a question names, only these small words change nothing about them ("over the next week",
/// "this or next month", "before tomorrow" are other days).
const PLAIN: &[&str] = &[
    "what", "which", "when", "where", "how", "much", "many", "is", "are", "was", "were", "do", "does", "did", "have", "has", "had", "will", "can", "you", "tell", "me", "i", "we", "my", "our", "us", "the", "a", "any",
    "all", "for", "of", "to", "at", "s", "t", "time", "it", "its", "there", "please", "get", "got", "that",
];

/// What a question asks for, and the words in it that say of what: the bill, but whose?
struct Wants {
    kinds: Vec<Kind>,
    paid: bool,
    owed: bool,
    refund: bool,
    /// A hotel's booking, or a restaurant's.
    at: Option<HeroBookingKind>,
    /// The days it asks about, the first and the one after the last, as a `HeroWall` counts them.
    days: Option<(i64, i64)>,
    /// Asked for what is still to come ("next", "upcoming", "soon"): today's timed facts must not
    /// have passed, and results are ordered soonest first.
    future: bool,
    words: Vec<String>,
}

fn wants(question: &str, clock: &LocalClock) -> Option<Wants> {
    use know_text::Want;
    // Who sent it, or how many there are, is no fact of one email.
    if matches!(know_text::want(question), Want::Who | Want::HowMany) {
        return None;
    }
    let raw = question.to_lowercase().replace('\u{2019}', "'");
    let has_nt = raw.split(|c: char| !(c.is_alphanumeric() || c == '\'')).any(|w| w.ends_with("n't"));
    let q = format!(" {} ", question.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" "));
    let says = |phrase: &str| q.contains(&format!(" {phrase} "));
    let words = know_text::content_words(question);
    let has = |any: &[&str]| words.iter().any(|w| any.contains(&w.as_str()));
    let mut asked: Vec<&(Kind, &[&str], &[&str])> = KINDS.iter().filter(|(_, by, _)| has(by)).collect();
    if says("how much") && !says("how much time") && !asked.iter().any(|(k, ..)| *k == Kind::Bill) {
        asked.extend(KINDS.iter().filter(|(k, ..)| *k == Kind::Bill));
    }
    // What a flight costs is asked of its bill, and a code is asked for by its name.
    if let Some(first) = asked.iter().find(|(k, ..)| matches!(k, Kind::Code | Kind::Bill)).copied() {
        asked = vec![first];
    }
    if asked.is_empty() {
        return None;
    }
    // Days that can't be told for certain: no fact.
    let named = days_of(&says, clock);
    let rest = named.map_or_else(|| q.clone(), |(phrase, _)| q.replacen(&format!(" {phrase} "), " ", 1));
    let rest_tokens: Vec<&str> = rest.split_whitespace().collect();
    let small = |w: &str| !w.is_empty() && !PLAIN.contains(&w) && !words.iter().any(|named| named == w);
    // ("The next week" begins today, next week on Monday/Sunday. The next flight is only that.)
    let rolling = named.is_some_and(|(phrase, _)| phrase.contains(' ') && says(&format!("the {phrase}")));
    let bad_day_date = rest_tokens.iter().enumerate().any(|(i, &w)| {
        matches!(w, "day" | "date") && !i.checked_sub(1).and_then(|p| rest_tokens.get(p)).is_some_and(|p| matches!(*p, "what" | "which"))
    });
    if rolling || has_nt || NOT.iter().any(|w| says(w)) || bad_day_date || rest_tokens.iter().any(|w| TIMES.contains(w) || named.is_some() && (AROUND.contains(w) || small(w))) {
        return None;
    }
    let timed = |w: &str| named.is_some_and(|(phrase, _)| phrase.split(' ').any(|p| p == w));
    let future = named.is_some_and(|(phrase, _)| matches!(phrase, "next" | "upcoming" | "soon"));
    let days = named.map(|(_, days)| days);
    Some(Wants {
        kinds: asked.iter().map(|(k, ..)| *k).collect(),
        paid: has(&["paid", "charged", "receipt", "receipts"]),
        owed: has(&["due", "owe", "owes", "owed", "open"]),
        at: if has(&["hotel"]) { Some(HeroBookingKind::Hotel) } else if has(&["restaurant", "table"]) { Some(HeroBookingKind::Restaurant) } else { None },
        refund: has(&["refund", "refunds", "refunded"]),
        days,
        future,
        words: words.iter().filter(|w| !NO_NAME.contains(&w.as_str()) && !timed(w) && !asked.iter().any(|(_, by, beside)| by.contains(&w.as_str()) || beside.contains(&w.as_str()))).cloned().collect(),
    })
}

/// The days a question names, the first and the one after the last: a week from the region's first
/// weekday, a month from its first. And the words that named them.
fn days_of(says: &impl Fn(&str) -> bool, clock: &LocalClock) -> Option<(&'static str, (i64, i64))> {
    let today = clock.today();
    let week = today - clock.days_into_week(clock.now_ms);
    let first = today + 1 - i64::from(clock.civil(clock.now_ms).day);
    // The first of the month that a day not in this one is in.
    let month_of = |day: i64| day + 1 - i64::from(LocalClock::new(0, 0).civil(day * DAY).day);
    let (next, after) = (month_of(first + 31), month_of(month_of(first + 31) + 31));
    [
        ("today", (today, today + 1)),
        ("tomorrow", (today + 1, today + 2)),
        ("yesterday", (today - 1, today)),
        ("this week", (week, week + 7)),
        ("next week", (week + 7, week + 14)),
        ("last week", (week - 7, week)),
        ("this month", (first, next)),
        ("next month", (next, after)),
        ("last month", (month_of(first - 1), first)),
        ("next", (today, i64::MAX)),
        ("upcoming", (today, i64::MAX)),
        ("soon", (today, i64::MAX)),
    ]
    .into_iter()
    .find(|(phrase, _)| says(phrase))
}

/// The words to look for the emails of a fact with, when the question asks for one: its own, and those such
/// emails have ("bills" is also a bill, or an invoice).
pub(crate) fn looks_for(question: &str, clock: &LocalClock) -> Option<String> {
    let wants = wants(question, clock)?;
    let theirs = wants.kinds.iter().map(|k| match k {
        Kind::Code => "code",
        Kind::Bill if wants.refund => "refund",
        Kind::Bill if wants.paid => "receipt paid",
        Kind::Bill => "bill invoice due",
        Kind::Parcel => "package parcel tracking shipped delivery",
        Kind::Flight => "flight",
        Kind::Booking => "booking reservation appointment",
    });
    Some(wants.words.iter().map(String::as_str).chain(theirs).collect::<Vec<_>>().join(" "))
}

/// A fact, and the email it's from.
pub(crate) struct Known {
    pub key: Key,
    pub message: String,
    pub from: String,
    pub date_ms: i64,
    pub said: String,
}

/// The facts among these conversations that answer it, newest first (or soonest event first for
/// "next"/"upcoming"/"soon"). An email is asked only when everything the question names stands in it:
/// one about the door code gets no sign-in code. `may`: whether anything may be said of one, asked
/// only of those that have a fact.
pub(crate) fn facts(st: &Store, question: &str, among: Vec<Key>, clock: &LocalClock, mut may: impl FnMut(&Key) -> bool) -> Vec<Known> {
    let Some(wants) = wants(question, clock) else { return vec![] };
    if wants.kinds.contains(&Kind::Code) {
        return code_facts(st, &wants, among, clock, &mut may);
    }
    let mut snaps: Vec<(Key, ThreadSnapshot)> = among
        .into_iter()
        .filter_map(|key| {
            let snap = inbox_core::caught::once(|| ("fact", &key.account, &key.id, crate::read::seen_newest(st, &key.account, &key.id)), || snapshot_thread(st, &key.account, &key.id).ok().flatten())
                .flatten()?;
            snap.pre.injection_signals.is_empty().then_some((key, snap))
        })
        .collect();
    snaps.sort_by_key(|(_, s)| std::cmp::Reverse(s.message_date_ms));

    let mut allowed: HashMap<Key, bool> = HashMap::new();
    let mut allow = |k: &Key| *allowed.entry(k.clone()).or_insert_with(|| may(k));
    let mut sender_cache: HashMap<(String, bool, String), (i64, Vec<(Key, ThreadSnapshot)>)> = HashMap::new();
    let mut extra_snaps: usize = 0;
    let wall_now = inbox_api::hero_wall_clock(clock).now_ms;

    struct Candidate<'a> {
        key: &'a Key,
        snap: &'a ThreadSnapshot,
        hero: &'a HeroFact,
        who: String,
        from_addr: String,
        when_ms: Option<i64>,
    }

    let mut candidates: Vec<Candidate<'_>> = vec![];
    for (idx, (key, snap)) in snaps.iter().enumerate() {
        let Some(hero) = snap.hero.as_ref() else { continue };
        let newer = &snaps[..idx];
        // Deduplicate moving flights/bookings and updating parcels BEFORE date filtering so an older
        // email for a rescheduled flight or delivered parcel cannot slip through.
        if superseded(st, key, snap, hero, newer, &snaps[idx + 1..], &mut allow) {
            continue;
        }
        if !fits_wants(hero, &wants) {
            continue;
        }
        if !matches_words(snap, &wants.words) {
            continue;
        }
        let when = event_wall(hero);
        if let Some((from, to)) = wants.days {
            let Some(w) = when else { continue };
            if !(from..to).contains(&w.ms.div_euclid(DAY)) {
                continue;
            }
            if wants.future && !w.date_only && w.ms < wall_now {
                continue;
            }
        }
        if !allow(key) {
            continue;
        }
        if let HeroFact::Total { kind: HeroTotalKind::Invoice, amount, reference, .. } = hero
            && invoice_settled(st, key, snap, amount, reference.as_deref(), &snaps, &mut sender_cache, &mut extra_snaps, &mut allow)
        {
            continue;
        }
        let who = sender_label(snap);
        candidates.push(Candidate { key, snap, hero, who, from_addr: snap.from_addr.trim().to_ascii_lowercase(), when_ms: when.map(|w| w.ms) });
    }

    if wants.future {
        candidates.sort_by_key(|c| (c.when_ms.unwrap_or(i64::MAX), std::cmp::Reverse(c.snap.message_date_ms)));
    }

    let mut told: Vec<String> = vec![];
    let mut picked: Vec<Candidate<'_>> = vec![];
    for c in candidates {
        let Some((same, _)) = words_of(c.hero, &wants, &c.who, &c.from_addr, clock) else { continue };
        if picked.len() < FACTS && !told.contains(&same) && allow(c.key) {
            told.push(same);
            picked.push(c);
        }
    }

    let ambiguous = ambiguous_names(picked.iter().map(|c| (c.who.as_str(), c.from_addr.as_str())));
    picked
        .into_iter()
        .filter_map(|c| {
            let label = disambiguate(&c.who, &c.from_addr, &ambiguous);
            let (_, said) = words_of(c.hero, &wants, &label, &c.from_addr, clock)?;
            Some(Known { key: c.key.clone(), message: c.snap.newest_entry_id.clone(), from: label, date_ms: c.snap.message_date_ms, said })
        })
        .collect()
}

fn code_facts(st: &Store, wants: &Wants, among: Vec<Key>, clock: &LocalClock, may: &mut impl FnMut(&Key) -> bool) -> Vec<Known> {
    if wants.days.is_some_and(|(from, to)| !(from..to).contains(&clock.today())) {
        return vec![];
    }
    struct CodeItem {
        key: Key,
        message: String,
        who: String,
        from_addr: String,
        date_ms: i64,
        code: String,
        until: String,
    }
    let mut found: Vec<CodeItem> = among
        .into_iter()
        .filter_map(|key| {
            inbox_core::caught::once(|| ("fact", &key.account, &key.id, crate::read::seen_newest(st, &key.account, &key.id)), || {
                let snap = snapshot_thread(st, &key.account, &key.id).ok()??;
                if !snap.pre.injection_signals.is_empty() || !matches_words(&snap, &wants.words) {
                    return None;
                }
                // The one its row offers: read whole, from a sender without a sign of an impostor, and still fresh.
                let row = crate::list::summaries(st, "@live", std::slice::from_ref(&key)).ok()?.pop()?;
                let signin = row.signin.as_ref().filter(|f| !f.offers_none())?;
                let code = signin.code.as_ref().or(signin.code_to_copy.as_ref())?;
                if !inbox_core::signin::fresh(row.facts.date, signin.expires, clock.now_ms) {
                    return None;
                }
                let until = signin.expires.map(|t| format!(", good until {}", clock.time(t))).unwrap_or_default();
                Some(CodeItem {
                    key: key.clone(),
                    message: snap.newest_entry_id.clone(),
                    who: sender_label(&snap),
                    from_addr: snap.from_addr.trim().to_ascii_lowercase(),
                    date_ms: snap.message_date_ms,
                    code: code.clone(),
                    until,
                })
            })
            .flatten()
        })
        .collect();
    found.sort_by_key(|c| std::cmp::Reverse(c.date_ms));
    let mut told: Vec<(String, String)> = vec![];
    let mut picked: Vec<CodeItem> = vec![];
    for c in found {
        let same = (c.from_addr.clone(), c.code.clone());
        if picked.len() < FACTS && !told.contains(&same) && may(&c.key) {
            told.push(same);
            picked.push(c);
        }
    }
    let ambiguous = ambiguous_names(picked.iter().map(|c| (c.who.as_str(), c.from_addr.as_str())));
    picked
        .into_iter()
        .map(|c| {
            let label = disambiguate(&c.who, &c.from_addr, &ambiguous);
            let said = format!("{label}: your code is {}{}", plain(&c.code), c.until);
            Known { key: c.key, message: c.message, from: label, date_ms: c.date_ms, said }
        })
        .collect()
}

fn sender_label(snap: &ThreadSnapshot) -> String {
    Some(plain(&inbox_store::text::best_name(&snap.from_name, Some(&snap.from_addr).filter(|a| !a.is_empty()).map(String::as_str))))
        .filter(|w| !w.is_empty())
        .unwrap_or_else(|| "Unknown sender".into())
}

/// Display names that appear with more than one distinct sender address among the chosen facts.
fn ambiguous_names<'a>(items: impl Iterator<Item = (&'a str, &'a str)>) -> BTreeSet<String> {
    let mut by_name: HashMap<String, BTreeSet<String>> = HashMap::new();
    for (who, addr) in items {
        by_name.entry(who.to_ascii_lowercase()).or_default().insert(addr.to_owned());
    }
    by_name.into_iter().filter(|(_, addrs)| addrs.len() > 1).map(|(name, _)| name).collect()
}

fn disambiguate(who: &str, from_addr: &str, ambiguous: &BTreeSet<String>) -> String {
    if !from_addr.is_empty() && ambiguous.contains(&who.to_ascii_lowercase()) && !who.to_ascii_lowercase().contains(from_addr) {
        format!("{who} ({})", plain(from_addr))
    } else {
        who.to_owned()
    }
}

fn same_sender(a: &str, b: &str) -> bool {
    let (a, b) = (a.trim().to_ascii_lowercase(), b.trim().to_ascii_lowercase());
    !a.is_empty() && (a == b || crate::impostor::same_organisation(&a, std::slice::from_ref(&b)))
}

fn fits_wants(hero: &HeroFact, wants: &Wants) -> bool {
    match hero {
        HeroFact::Total { kind, .. } if wants.kinds.contains(&Kind::Bill) => {
            if wants.refund { *kind == HeroTotalKind::Refund } else if wants.paid { *kind == HeroTotalKind::Receipt } else if wants.owed { *kind == HeroTotalKind::Invoice } else { *kind != HeroTotalKind::Refund }
        }
        HeroFact::Package { .. } => wants.kinds.contains(&Kind::Parcel),
        HeroFact::Flight { .. } => wants.kinds.contains(&Kind::Flight),
        HeroFact::Booking { kind, .. } => wants.kinds.contains(&Kind::Booking) && wants.at.is_none_or(|at| at == *kind),
        _ => false,
    }
}

fn event_wall(hero: &HeroFact) -> Option<&HeroWall> {
    match hero {
        HeroFact::Total { kind: HeroTotalKind::Invoice, due, .. } => due.as_ref(),
        HeroFact::Package { stage, arrives, .. } if *stage != HeroPackageStage::Delivered => arrives.as_ref(),
        HeroFact::Flight { departs, .. } => departs.as_ref(),
        HeroFact::Booking { starts, .. } => starts.as_ref(),
        _ => None,
    }
}

/// Whether `hero` in `snap` is already superseded by a newer unwarned email in `newer` (same account):
/// a rescheduled flight/booking, a cancelled reservation, or a newer parcel status.
fn superseded(
    st: &Store,
    key: &Key,
    snap: &ThreadSnapshot,
    hero: &HeroFact,
    newer: &[(Key, ThreadSnapshot)],
    older: &[(Key, ThreadSnapshot)],
    allow: &mut impl FnMut(&Key) -> bool,
) -> bool {
    match hero {
        HeroFact::Flight { number, confirmation, .. } => newer.iter().any(|(nk, ns)| {
            if nk.account != key.account {
                return false;
            }
            match ns.hero.as_ref() {
                Some(HeroFact::Flight { number: n2, confirmation: c2, .. }) => same_flight(number, confirmation.as_deref(), n2, c2.as_deref()) && allow(nk),
                _ => ns.message_date_ms > snap.message_date_ms && cancels_confirmation(st, nk, ns, confirmation.as_deref()) && allow(nk),
            }
        }),
        HeroFact::Booking { kind, name, confirmation, .. } => newer.iter().any(|(nk, ns)| {
            if nk.account != key.account {
                return false;
            }
            match ns.hero.as_ref() {
                Some(HeroFact::Booking { kind: k2, name: n2, confirmation: c2, .. }) => same_booking(snap, *kind, name, confirmation.as_deref(), ns, *k2, n2, c2.as_deref()) && allow(nk),
                _ => ns.message_date_ms > snap.message_date_ms && cancels_confirmation(st, nk, ns, confirmation.as_deref()) && allow(nk),
            }
        }),
        HeroFact::Package { number, item, .. } => {
            let other_tracked = older
                .iter()
                .chain(std::iter::once(&(key.clone(), snap.clone())))
                .filter(|(ok, os)| ok.account == key.account && same_sender(&os.from_addr, &snap.from_addr))
                .filter_map(|(_, os)| match os.hero.as_ref() {
                    Some(HeroFact::Package { number: Some(n), .. }) if !n.trim().is_empty() => Some(n.trim().to_ascii_uppercase()),
                    _ => None,
                })
                .collect::<BTreeSet<_>>()
                .len();
            newer.iter().any(|(nk, ns)| {
                if nk.account != key.account {
                    return false;
                }
                let Some(HeroFact::Package { number: n2, item: i2, .. }) = ns.hero.as_ref() else { return false };
                same_parcel(ns, n2.as_deref(), i2.as_deref(), snap, number.as_deref(), item.as_deref(), other_tracked <= 1) && allow(nk)
            })
        }
        _ => false,
    }
}

fn norm_code(s: Option<&str>) -> Option<String> {
    s.map(|v| v.trim().to_ascii_uppercase()).filter(|v| !v.is_empty())
}

fn same_flight(n1: &str, c1: Option<&str>, n2: &str, c2: Option<&str>) -> bool {
    match (norm_code(c1), norm_code(c2)) {
        (Some(a), Some(b)) => a == b,
        _ => {
            let (a, b) = (n1.trim().to_ascii_uppercase(), n2.trim().to_ascii_uppercase());
            !a.is_empty() && a == b
        }
    }
}

fn same_booking(s1: &ThreadSnapshot, k1: HeroBookingKind, n1: &str, c1: Option<&str>, s2: &ThreadSnapshot, k2: HeroBookingKind, n2: &str, c2: Option<&str>) -> bool {
    match (norm_code(c1), norm_code(c2)) {
        (Some(a), Some(b)) => a == b,
        _ => {
            let label = |n: &str, s: &ThreadSnapshot| {
                let n = plain(n);
                if n.is_empty() { sender_label(s) } else { n }.to_ascii_lowercase()
            };
            k1 == k2 && same_sender(&s1.from_addr, &s2.from_addr) && label(n1, s1) == label(n2, s2)
        }
    }
}

fn same_parcel(
    newer_snap: &ThreadSnapshot,
    newer_num: Option<&str>,
    newer_item: Option<&str>,
    older_snap: &ThreadSnapshot,
    older_num: Option<&str>,
    older_item: Option<&str>,
    only_tracked_from_sender: bool,
) -> bool {
    match (norm_code(newer_num), norm_code(older_num)) {
        (Some(a), Some(b)) => a == b,
        (None, Some(_)) => {
            if !same_sender(&newer_snap.from_addr, &older_snap.from_addr) {
                return false;
            }
            let (r1, r2) = (parcel_refs(newer_snap), parcel_refs(older_snap));
            if !r1.is_empty() && !r2.is_empty() {
                return !r1.is_disjoint(&r2);
            }
            if let (Some(a), Some(b)) = (norm_code(newer_item), norm_code(older_item))
                && a != b
            {
                return false;
            }
            only_tracked_from_sender
        }
        _ => {
            if !same_sender(&newer_snap.from_addr, &older_snap.from_addr) {
                return false;
            }
            let (r1, r2) = (parcel_refs(newer_snap), parcel_refs(older_snap));
            if !r1.is_empty() && !r2.is_empty() {
                return !r1.is_disjoint(&r2);
            }
            if let (Some(a), Some(b)) = (norm_code(newer_item), norm_code(older_item)) {
                return a == b;
            }
            true
        }
    }
}

/// Order/parcel reference numbers in a parcel message (like "SW-7741" or "40918837").
fn parcel_refs(snap: &ThreadSnapshot) -> BTreeSet<String> {
    let text = format!("{} {}", snap.subject, snap.pre.visible_text);
    text.split_whitespace()
        .filter_map(|w| {
            let w = w.trim_matches(|c: char| !c.is_alphanumeric());
            let digits = w.chars().filter(char::is_ascii_digit).count();
            let plain = w.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
            let named = w.len() >= 5 && digits >= 3 && w.chars().any(|c| c.is_ascii_alphabetic());
            (plain && (named || digits >= 8 && digits == w.len())).then(|| w.to_ascii_lowercase())
        })
        .collect()
}

/// Whether a newer email cancels the reservation bearing `confirmation`.
fn cancels_confirmation(st: &Store, key: &Key, snap: &ThreadSnapshot, confirmation: Option<&str>) -> bool {
    let Some(conf) = norm_code(confirmation) else { return false };
    let text = format!("{} {}", snap.subject, snap.pre.visible_text);
    let html_cancelled = st
        .html_original(&key.account, &key.id, &snap.newest_entry_id)
        .ok()
        .flatten()
        .is_some_and(|bytes| {
            let s = String::from_utf8_lossy(&bytes[..bytes.len().min(64 * 1024)]).to_ascii_lowercase();
            s.contains("reservationcancel") && contains_token(&s, &conf.to_ascii_lowercase())
        });
    if html_cancelled {
        return true;
    }
    let low = text.to_ascii_lowercase();
    contains_token(&low, &conf.to_ascii_lowercase())
        && (low.contains("cancelled") || low.contains("canceled"))
        && !["if ", "unless ", "will be cancel", "may be cancel", "free cancel"].iter().any(|w| low.contains(w))
}

fn contains_token(hay: &str, needle: &str) -> bool {
    let mut from = 0;
    while let Some(at) = hay[from..].find(needle) {
        let at = from + at;
        let before = hay[..at].chars().next_back().is_none_or(|c| !c.is_alphanumeric());
        let after = hay[at + needle.len()..].chars().next().is_none_or(|c| !c.is_alphanumeric());
        if before && after {
            return true;
        }
        from = at + needle.len().max(1);
    }
    false
}

/// Whether an invoice has been settled by a newer unwarned receipt, refund, or cancellation from the same sender.
#[allow(clippy::too_many_arguments)]
fn invoice_settled(
    st: &Store,
    key: &Key,
    inv: &ThreadSnapshot,
    inv_amount: &str,
    inv_ref: Option<&str>,
    among: &[(Key, ThreadSnapshot)],
    cache: &mut HashMap<(String, bool, String), (i64, Vec<(Key, ThreadSnapshot)>)>,
    extra_snaps: &mut usize,
    allow: &mut impl FnMut(&Key) -> bool,
) -> bool {
    if among.iter().any(|(ok, os)| ok != key && ok.account == key.account && settles_invoice(inv, inv_amount, inv_ref, os) && allow(ok)) {
        return true;
    }
    let Some((is_domain, target)) = sender_match(&inv.from_addr) else { return false };
    let cache_key = (key.account.clone(), is_domain, target.clone());
    let needs_query = cache.get(&cache_key).is_none_or(|(cached_after, _)| *cached_after > inv.message_date_ms);
    if needs_query && *extra_snaps < EXTRA_SNAPS {
        let matcher = if is_domain { inbox_store::know::SenderMatch::Domain(&target) } else { inbox_store::know::SenderMatch::Address(&target) };
        let entry = cache.entry(cache_key.clone()).or_insert_with(|| (inv.message_date_ms, vec![]));
        if let Ok(convs) = st.newer_from_sender(&key.account, matcher, inv.message_date_ms, SETTLE_LIMIT) {
            let mut capped = false;
            for conv in convs {
                let k = Key::new(key.account.clone(), conv);
                if k == *key || among.iter().any(|(ak, _)| *ak == k) || entry.1.iter().any(|(ck, _)| *ck == k) {
                    continue;
                }
                if !allow(&k) {
                    continue;
                }
                if *extra_snaps >= EXTRA_SNAPS {
                    capped = true;
                    break;
                }
                *extra_snaps += 1;
                let snap = inbox_core::caught::once(
                    || ("fact", &k.account, &k.id, crate::read::seen_newest(st, &k.account, &k.id)),
                    || snapshot_thread(st, &k.account, &k.id).ok().flatten(),
                )
                .flatten();
                if let Some(snap) = snap
                    && snap.pre.injection_signals.is_empty()
                {
                    entry.1.push((k, snap));
                }
            }
            if !capped && inv.message_date_ms < entry.0 {
                entry.0 = inv.message_date_ms;
            }
        }
    }
    cache
        .get(&cache_key)
        .is_some_and(|(_, extra)| extra.iter().any(|(ok, os)| ok != key && settles_invoice(inv, inv_amount, inv_ref, os) && allow(ok)))
}

fn sender_match(from_addr: &str) -> Option<(bool, String)> {
    let addr = from_addr.trim().to_ascii_lowercase();
    if addr.is_empty() || !addr.contains('@') {
        return None;
    }
    if crate::impostor::same_organisation(&addr, std::slice::from_ref(&addr))
        && let Some((_, domain)) = addr.rsplit_once('@')
        && let Some(reg) = inbox_domain::registrable(domain)
    {
        return Some((true, reg));
    }
    Some((false, addr))
}

fn amount_digits(s: &str) -> String {
    s.chars().filter(char::is_ascii_digit).collect()
}

fn same_money(a: &str, b: &str) -> bool {
    let currency = |s: &str| {
        if s.contains('$') || s.to_ascii_uppercase().contains("USD") {
            Some("USD")
        } else if s.contains('€') || s.to_ascii_uppercase().contains("EUR") {
            Some("EUR")
        } else if s.contains('£') || s.to_ascii_uppercase().contains("GBP") {
            Some("GBP")
        } else if s.contains('¥') || s.to_ascii_uppercase().contains("JPY") {
            Some("JPY")
        } else {
            None
        }
    };
    if let (Some(ca), Some(cb)) = (currency(a), currency(b))
        && ca != cb
    {
        return false;
    }
    let cents = |s: &str| -> Option<i64> {
        let at = s.find(|c: char| c.is_ascii_digit())?;
        crate::ai::glance::number_at(s, at).map(|(_, v)| (v * 100.0).round() as i64)
    };
    match (cents(a), cents(b)) {
        (Some(ca), Some(cb)) if ca > 0 => ca == cb,
        _ => {
            let (da, db) = (amount_digits(a), amount_digits(b));
            !da.is_empty() && da == db
        }
    }
}

fn settles_invoice(inv: &ThreadSnapshot, inv_amount: &str, inv_ref: Option<&str>, other: &ThreadSnapshot) -> bool {
    if other.message_date_ms <= inv.message_date_ms || !same_sender(&inv.from_addr, &other.from_addr) {
        return false;
    }
    let other_text = format!("{}\n{}", other.subject, other.pre.visible_text);
    let other_low = other_text.to_lowercase().replace('\u{2019}', "'");
    let inv_ref_norm = inv_ref.map(str::trim).filter(|r| !r.is_empty());

    let (settled_kind, other_amt, other_ref) = match other.hero.as_ref() {
        Some(HeroFact::Total { kind: HeroTotalKind::Receipt | HeroTotalKind::Refund, amount, reference, .. }) => {
            (true, Some(amount.as_str()), reference.clone())
        }
        Some(HeroFact::Total { kind: HeroTotalKind::Invoice, .. }) => (false, None, None),
        _ => {
            const PAID_PHRASES: &[&str] = &[
                "payment received", "received your payment", "thank you for your payment", "thanks for your payment",
                "paid in full", "payment confirmed", "payment confirmation", "payment successful", "has been paid",
                "was paid", "you paid", "total paid", "amount paid", "receipt", "refund", "refunded",
            ];
            let unpaid_guard = ["unpaid", "not paid", "not been paid", "hasn't been paid"].iter().any(|w| other_low.contains(w));
            let looks_paid = !unpaid_guard && (PAID_PHRASES.iter().any(|w| other_low.contains(w)) || contains_token(&other_low, "paid"));
            let cancelled = crate::ai::owed::is_cancelled(&other.subject, &other.pre.visible_text);
            let still_owed = !cancelled && crate::ai::owed::to_pay_uncancelled(&other.subject, &other.pre.visible_text).is_some();
            if (looks_paid && !still_owed) || cancelled {
                let extracted_ref = crate::ai::glance::reference_in(&other.subject, &other.subject.to_ascii_lowercase())
                    .or_else(|| crate::ai::glance::reference_in(&other.pre.visible_text, &other.pre.visible_text.to_ascii_lowercase()));
                (true, None, extracted_ref)
            } else {
                (false, None, None)
            }
        }
    };
    if !settled_kind {
        return false;
    }
    let same_ref = inv_ref_norm.is_some_and(|r| {
        other_ref.as_deref().is_some_and(|o| o.eq_ignore_ascii_case(r))
            || (r.len() >= 3 && contains_token(&other_low, &r.to_ascii_lowercase()))
    });
    let diff_ref = matches!((inv_ref_norm, other_ref.as_deref()), (Some(a), Some(b)) if !a.eq_ignore_ascii_case(b));
    if same_ref {
        return true;
    }
    if diff_ref {
        return false;
    }
    other_amt.is_some_and(|a| same_money(inv_amount, a))
        || other.pre.amounts.iter().any(|a| same_money(inv_amount, a))
}

/// Fold diacritics and lowercase a character for exact/plural word matching.
fn fold_char(c: char) -> char {
    match c.to_lowercase().next().unwrap_or(c) {
        'à'..='å' => 'a',
        'ç' => 'c',
        'è'..='ë' => 'e',
        'ì'..='ï' => 'i',
        'ñ' => 'n',
        'ò'..='ö' | 'ø' => 'o',
        'ù'..='ü' => 'u',
        'ý' | 'ÿ' => 'y',
        other => other,
    }
}

fn folded_words(text: &str) -> Vec<String> {
    let mut out = vec![];
    let mut cur = String::new();
    for c in text.chars() {
        if c.is_alphanumeric() {
            cur.push(fold_char(c));
        } else if !cur.is_empty() {
            out.push(std::mem::take(&mut cur));
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// Exact or plain-plural match between a query word and a text word (never a 4-char prefix like
/// "mark" matching "market").
fn exact_or_plural(q: &str, h: &str) -> bool {
    if h == q {
        return true;
    }
    if q.chars().all(|c| c.is_ascii_digit()) {
        return false;
    }
    h.strip_prefix(q).is_some_and(|r| matches!(r, "s" | "es"))
        || q.strip_prefix(h).is_some_and(|r| matches!(r, "s" | "es"))
        || q.strip_suffix('y').is_some_and(|stem| !stem.is_empty() && h.strip_prefix(stem) == Some("ies"))
        || h.strip_suffix('y').is_some_and(|stem| !stem.is_empty() && q.strip_prefix(stem) == Some("ies"))
}

const GREETINGS: &[&str] = &[
    "good morning", "good afternoon", "good evening",
    "greetings", "hello", "bonjour", "hallo", "dear", "hola", "ciao", "hey", "hi",
];
const RECIPIENT_HEADERS: &[&str] = &[
    "bill to:", "billed to:", "invoice to:", "invoiced to:", "customer:", "customer name:",
    "account holder:", "account name:", "prepared for:", "recipient:", "attn:", "attention:", "to:",
];

/// Strip a leading recipient greeting ("Hi Alex,", "Dear Alex Smith,") from one line.
fn strip_greeting_line(line: &str) -> String {
    let low = line.trim().to_lowercase();
    for g in GREETINGS {
        let Some(after) = low.strip_prefix(g) else { continue };
        let Some(first) = after.chars().next() else { continue };
        if !first.is_whitespace() && first != ',' {
            continue;
        }
        let rest = after.trim_start_matches(|c: char| c.is_whitespace() || c == ',');
        if let Some(pos) = rest.find(|c: char| matches!(c, ',' | '!' | ':' | ';' | '\u{2014}' | '\u{2013}')) {
            let name = &rest[..pos];
            let count = name.split_whitespace().count();
            if (1..=4).contains(&count) {
                let tail = &rest[pos + rest[pos..].chars().next().map_or(1, char::len_utf8)..];
                return tail.trim_start().to_owned();
            }
        }
        if rest.split_whitespace().count() <= 4 {
            return String::new();
        }
    }
    low
}

/// Remove opening recipient greetings and recipient-addressed lines from a body so "Hi Alex," or
/// "Bill to: Alex" on a utility invoice doesn't match a question asking about Alex's bill.
fn strip_greetings(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut non_empty = 0usize;
    let mut skip_next_name = false;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let low = trimmed.to_lowercase();
        if skip_next_name {
            skip_next_name = false;
            if !low.contains(':') && !low.chars().any(|c| c.is_ascii_digit()) && low.split_whitespace().count() <= 4 {
                continue;
            }
        }
        if let Some(hdr) = RECIPIENT_HEADERS.iter().find(|h| low.starts_with(**h)) {
            if low[hdr.len()..].trim().is_empty() {
                skip_next_name = true;
            }
            continue;
        }
        let kept = if non_empty < 5 { strip_greeting_line(trimmed) } else { low };
        non_empty += 1;
        if !kept.is_empty() {
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(&kept);
        }
    }
    out
}

fn searchable_text(snap: &ThreadSnapshot) -> String {
    let mut out = format!("{} {} {}", snap.from_name, snap.from_addr, strip_greeting_line(&snap.subject));
    let body = strip_greetings(&snap.pre.visible_text);
    if !body.is_empty() {
        out.push('\n');
        out.push_str(&body);
    }
    for a in &snap.pre.attachments {
        out.push('\n');
        out.push_str(&a.name);
    }
    out
}

fn matches_words(snap: &ThreadSnapshot, words: &[String]) -> bool {
    if words.is_empty() {
        return true;
    }
    let hay = folded_words(&searchable_text(snap));
    words.iter().all(|w| {
        let q: String = w.chars().map(fold_char).collect();
        !q.is_empty() && hay.iter().any(|h| exact_or_plural(&q, h))
    })
}

fn words_of(hero: &HeroFact, wants: &Wants, who: &str, from_addr: &str, clock: &LocalClock) -> Option<(String, String)> {
    let day = |w: &HeroWall| on(w, clock);
    let behind = |what: &str, value: &Option<String>| value.as_deref().map(plain).filter(|v| !v.is_empty()).map(|v| format!(" ({what}{v})")).unwrap_or_default();
    match hero {
        HeroFact::Total { kind, amount, due, reference, .. } if wants.kinds.contains(&Kind::Bill) => {
            if !fits_wants(hero, wants) {
                return None;
            }
            let what = match kind {
                HeroTotalKind::Invoice => "a bill for",
                HeroTotalKind::Receipt => "a receipt for",
                HeroTotalKind::Refund => "a refund of",
            };
            let due = due.as_ref().filter(|_| *kind == HeroTotalKind::Invoice).map(|w| format!(", due {}", day(w))).unwrap_or_default();
            let amount = plain(amount);
            Some((format!("{from_addr} {who} {what} {amount} {reference:?} {due}"), format!("{who}: {what} {amount}{due}{}", behind("number ", reference))))
        }
        HeroFact::Package { stage, carrier, item, number, arrives, .. } if wants.kinds.contains(&Kind::Parcel) => {
            let stage_words = match stage {
                HeroPackageStage::Preparing => "being prepared",
                HeroPackageStage::Shipped => "on its way",
                HeroPackageStage::OutForDelivery => "out for delivery",
                HeroPackageStage::Delivered => "delivered",
                HeroPackageStage::Problem => "a problem with the delivery",
            };
            let arrives = arrives.as_ref().filter(|_| *stage != HeroPackageStage::Delivered).map(|w| format!(", arrives {}", day(w))).unwrap_or_default();
            let item = item.as_deref().map(plain).filter(|i| !i.is_empty()).map(|i| format!("{i}, ")).unwrap_or_default();
            let carrier = carrier.as_deref().map(plain).filter(|c| !c.is_empty()).map(|c| format!("{c} ")).unwrap_or_default();
            let behind = match number.as_deref().map(plain).filter(|n| !n.is_empty()) {
                Some(n) => format!(" ({carrier}{n})"),
                None if carrier.is_empty() => String::new(),
                None => format!(" ({})", carrier.trim_end()),
            };
            // Of one parcel the newest email says how it stands.
            let same = number.as_deref().map(|n| n.trim().to_ascii_uppercase()).filter(|n| !n.is_empty()).unwrap_or_else(|| format!("{from_addr} {who} {item}"));
            Some((same, format!("{who}: {item}{stage_words}{arrives}{behind}")))
        }
        HeroFact::Flight { number, from, to, departs, arrives, confirmation, .. } if wants.kinds.contains(&Kind::Flight) => {
            let (from, to) = (plain(from), plain(to));
            let route = if from.is_empty() || to.is_empty() { String::new() } else { format!(" from {from} to {to}") };
            let leaves = departs.as_ref().map(|w| format!(", leaves {}", day(w))).unwrap_or_default();
            let lands = arrives.as_ref().map(|w| format!(", lands {}", on_the_same(departs.as_ref(), w, clock))).unwrap_or_default();
            let number = plain(number);
            let same = norm_code(confirmation.as_deref()).unwrap_or_else(|| number.to_ascii_uppercase());
            Some((same, format!("Flight {number}{route}{leaves}{lands}{}", behind("confirmation ", confirmation))))
        }
        HeroFact::Booking { kind, name, starts, ends, place, confirmation, .. } if wants.kinds.contains(&Kind::Booking) && wants.at.is_none_or(|at| at == *kind) => {
            let name = Some(plain(name)).filter(|n| !n.is_empty()).unwrap_or_else(|| who.to_owned());
            let hotel = *kind == HeroBookingKind::Hotel;
            let starts_at = starts.as_ref().map(|w| format!(", {}{}", if hotel { "from " } else { "" }, day(w))).unwrap_or_default();
            let ends = ends.as_ref().map(|w| format!(" to {}", on_the_same(starts.as_ref(), w, clock))).unwrap_or_default();
            let place = place.as_deref().map(plain).filter(|p| !p.is_empty() && *p != name).map(|p| format!(", {p}")).unwrap_or_default();
            let same = norm_code(confirmation.as_deref()).unwrap_or_else(|| format!("{from_addr} {kind:?} {}", name.to_ascii_lowercase()));
            Some((same, format!("{name}{starts_at}{ends}{place}{}", behind("confirmation ", confirmation))))
        }
        _ => None,
    }
}

/// A day as the sender wrote it, with its year when that isn't this one.
fn on(w: &HeroWall, clock: &LocalClock) -> String {
    let utc = LocalClock::new(0, 0);
    let year = utc.civil(w.ms).year;
    if w.date_only && year != clock.civil(clock.now_ms).year { format!("{}, {year}", inbox_api::format_date_only_utc(w.ms)) } else { inbox_api::format_hero_wall(w, clock) }
}
fn on_the_same(first: Option<&HeroWall>, w: &HeroWall, clock: &LocalClock) -> String {
    if w.date_only { on(w, clock) } else { inbox_api::format_hero_wall_then(first, w, clock) }
}

/// Words of the mail's in a sentence of the app's: one line, not too long, and nothing that a chat would
/// read as a source's number, a link or a heading.
pub(crate) fn plain(words: &str) -> String {
    let marks = |c: char| matches!(c, '\\' | '[' | ']' | '*' | '_' | '`' | '<' | '>' | '|' | '#' | '~' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}');
    let line = words.chars().filter(|c| !marks(*c)).collect::<String>().replace("://", " ");
    let line = line.split(|c: char| c.is_whitespace() || c.is_control()).filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ");
    if line.chars().count() <= LONGEST { line } else { format!("{}…", line.chars().take(LONGEST - 1).collect::<String>().trim_end()) }
}

/// Why no AI answers a question here now, as Ask says it (`nobody_to_ask`); None when one could, and in
/// the demo.
pub(crate) fn nobody(st: &Store, offline: bool, now_ms: i64) -> Option<&'static str> {
    if st.has_only_synthetic_accounts().unwrap_or(false) {
        return None;
    }
    let c = st.ai_config().ok()?;
    if c.off {
        return Some("notConfigured");
    }
    if !crate::ai::apple::may_answer(c.provider) {
        return Some("appleDoesNotAnswer");
    }
    let connected = match c.provider {
        AiProviderId::OpenCode => st.opencode().is_ok_and(|l| l.on) && !c.chat_model.is_empty(),
        p => !p.needs_key() || crate::ai::secrets::effective_key_source(&c, p) != KeySource::None,
    };
    if !connected {
        return Some("notConfigured");
    }
    // (With none set up, a connection wouldn't help.)
    if offline && !c.provider.answers_here() {
        return Some("offline");
    }
    let cap = c.cap_today();
    (st.ai_tokens_today(now_ms).ok()? >= cap.saturating_add(cap / 4)).then_some("budget")
}

/// Why a question went to no AI, and what the person can do about it.
pub(crate) fn nobody_to_ask(why: &str) -> &'static str {
    match why {
        "offline" => "You're offline, so the AI can't be asked. Try again when you're connected.",
        "notConfigured" => "Connect an AI in Settings › Sorting and AI to ask about your mail.",
        "appleDoesNotAnswer" => inbox_api::APPLE_ANSWERS_NOT,
        "openCodeAway" => "OpenCode isn't running. Start it in Settings › Sorting and AI.",
        "budget" => "Today's AI limit is used up. You can raise it in Settings › Sorting and AI.",
        "auth" => "The AI key was refused. Check it in Settings › Sorting and AI.",
        _ => "The AI can't be reached. Check its address in Settings › Sorting and AI.",
    }
}

/// The same under the search's answer, where nothing is asked of the person.
pub(crate) fn no_ai(why: &str) -> &'static str {
    match why {
        "offline" => "You're offline, so no AI could read them.",
        "budget" => "Today's AI limit is used up, so no AI read them.",
        "appleDoesNotAnswer" => inbox_api::APPLE_ANSWERS_NOT,
        _ => "No AI is on to read them.",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Saturday, December 26, 2026, noon.
    const NOW: i64 = 1_798_286_400_000;
    const NOON: i64 = NOW;

    fn say(question: &str, hero: &HeroFact) -> Option<String> {
        let clock = LocalClock::new(NOW, 0);
        words_of(hero, &wants(question, &clock)?, "Harbor Desk", "desk@harbor.example", &clock).map(|(_, said)| said)
    }

    #[test]
    fn each_kind_is_said_as_its_mail_has_it() {
        let day = |ms, date_only| Some(HeroWall { ms, date_only });
        let bill = HeroFact::Total { kind: HeroTotalKind::Invoice, amount: "$84.20".into(), due: day(NOON + 10 * DAY, true), reference: Some("INV-7".into()), link: None };
        assert_eq!(say("How much is the harbor bill?", &bill).as_deref(), Some("Harbor Desk: a bill for $84.20, due Jan 5, 2027 (number INV-7)"));
        let receipt = HeroFact::Total { kind: HeroTotalKind::Receipt, amount: "$84.20".into(), due: None, reference: None, link: None };
        assert_eq!(say("What did I pay the harbor?", &receipt).as_deref(), Some("Harbor Desk: a receipt for $84.20"));
        assert_eq!((say("Show me the harbor receipt", &bill), say("When does the refund come?", &receipt)), (None, None), "a bill is no receipt, and that no refund");
        let flight = HeroFact::Flight { number: "KE 214".into(), airline: None, from: "SFO".into(), to: "DEN".into(), departs: day(NOON + DAY, false), arrives: day(NOON + DAY + DAY / 12, false), confirmation: Some("K7Q2MX".into()), link: None };
        let said = say("When does my flight leave?", &flight).expect("said");
        assert!(said.starts_with("Flight KE 214 from SFO to DEN, leaves ") && said.contains(", lands ") && said.ends_with(" (confirmation K7Q2MX)"), "{said}");
        assert_eq!(say("How much was the flight?", &flight), None, "when it leaves is no price");
        assert_eq!(say("What do I owe the harbor?", &receipt), None, "it is paid");
        let table = HeroFact::Booking { kind: HeroBookingKind::Restaurant, name: "The [Pier] *Room*".into(), starts: day(NOON + DAY, false), ends: None, place: Some("4 Mill Road".into()), confirmation: None, link: None };
        let said = say("When is our reservation?", &table).expect("said");
        assert!(said.starts_with("The Pier Room, ") && said.ends_with(", 4 Mill Road"), "{said}");
        assert!(say("Where is our restaurant table?", &table).is_some());
        assert_eq!((say("What is the hotel address?", &table), say("Where is my check?", &table)), (None, None), "a restaurant is no hotel");
        // Delivered parcel omits "arrives ...".
        let delivered = HeroFact::Package { stage: HeroPackageStage::Delivered, carrier: Some("UPS".into()), item: None, number: None, arrives: day(NOON + DAY, true), link: None };
        assert_eq!(say("Where is my package?", &delivered).as_deref(), Some("Harbor Desk: delivered (UPS)"));
        // The same amount from two companies or two senders sharing a display name is two bills.
        let clock = LocalClock::new(NOW, 0);
        let same = |who, addr| words_of(&bill, &wants("What bills are due?", &clock).expect("asked"), who, addr, &clock).expect("said").0;
        assert_ne!(same("Harbor Electric", "billing@harbor.example"), same("Bay Water", "billing@baywater.example"));
        assert_ne!(same("Alex", "alex@north.example"), same("Alex", "alex@south.example"));
    }

    #[test]
    fn what_a_question_is_about() {
        let clock = LocalClock::new(NOW, 0);
        let about = |q: &str| wants(q, &clock).map(|w| (w.kinds, w.words));
        assert_eq!(about("How much is my electric bill this month?"), Some((vec![Kind::Bill], vec!["electric".into()])));
        assert_eq!(about("What did the flight to Denver cost?"), Some((vec![Kind::Bill], vec!["flight".into(), "denver".into()])));
        assert_eq!(about("whats the tracking number for the coffee beans"), Some((vec![Kind::Parcel], vec!["coffee".into(), "beans".into()])));
        // Saturday, December 26, 2026, and a month of thirty days.
        let named = |q: &str, day: i64| wants(q, &LocalClock::new(day * DAY, 0)).and_then(|w| w.days).map(|(a, b)| (a - day, b - day));
        let saturday = NOW.div_euclid(DAY);
        let sunday = saturday + 1;
        let april = 20_558; // April 15, 2026
        for (question, day, days) in [
            ("What is due today?", saturday, (0, 1)),
            ("What is due this week?", saturday, (-5, 2)),
            ("What is due next week?", saturday, (2, 9)),
            ("What is due this month?", saturday, (-25, 6)),
            ("What is due next month?", saturday, (6, 37)),
            ("What was due last month?", saturday, (-55, -25)),
            ("What is due this month?", april, (-14, 16)),
            ("What is due next month?", april, (16, 47)),
        ] {
            assert_eq!(named(question, day), Some(days), "{question} on {day}");
        }
        // Sunday-first locale starts "this week" on Sunday, not the Monday before it.
        {
            struct Reset(inbox_core::time::Formats);
            impl Drop for Reset {
                fn drop(&mut self) {
                    inbox_core::time::set_formats(self.0.clone());
                }
            }
            let prev = inbox_core::time::formats();
            let _reset = Reset(prev.clone());
            inbox_core::time::set_formats(inbox_core::time::Formats { first_weekday: 6, ..prev });
            assert_eq!(named("What is due this week?", sunday), Some((0, 7)));
            assert_eq!(named("What is due next week?", sunday), Some((7, 14)));
            assert_eq!(named("What was due last week?", sunday), Some((-7, 0)));
        }
        assert!(named("When is my next flight?", saturday).is_some_and(|(from, _)| from == 0));
        assert!(wants("When is my next flight?", &clock).is_some_and(|w| w.future));
        for unsure in [
            "What is due after today?", "What is due before tomorrow?", "What is due the day after tomorrow?", "What is due in a week from today?", "What is due today or tomorrow?",
            "What is due next Tuesday?", "What is due next year?", "What is due in the week of the fair?", "What was due last year?", "What bills are due this or next week?",
            "What is due this and next month?", "What was due last or this week?", "What bills are due next May?", "What is due in January?", "What is due in the next day?",
            "What is due in a day?", "What is due in 1 day?", "What is due over the next week?", "What is due the next week?", "What was due in the last month?",
            "What isn't due this week?", "What is due no later than next week?",
            "What bills are due past today?", "What bills are due until tomorrow?", "What bills are due since yesterday?", "What bills are due between today and tomorrow?",
            "What bills are due through next week?", "What bills are due within this week?", "What bills are due that day?", "What bills are due on that date?",
        ] {
            assert_eq!(about(unsure), None, "{unsure}");
        }
        for not in [
            "Which bills haven't I paid?", "Which bills havent I paid", "What did I not pay?", "Which packages didn\u{2019}t arrive with a delivery?",
            "Which bills can't I pay today?", "Which bills can\u{2019}t I pay today?", "Which bills cant I pay today?", "Which bills cannot I pay today?",
            "Which bills won't I pay?", "Which bills shouldn't I pay?", "Which bills couldn't I pay?", "Which bills wouldn't I pay?",
            "Which bills are unpaid?", "Which bills are nicht paid?", "Which bills ne sont pas paid?",
        ] {
            assert_eq!(about(not), None, "{not}");
        }
        for sure in ["What bills do I have to pay this week?", "How much is my bill this month?", "What's due today?", "When is the next payment due?", "Which of my bills are due next month?"] {
            assert!(wants(sure, &clock).is_some_and(|w| w.days.is_some() && w.words.is_empty()), "{sure}");
        }
        assert_eq!(about("What day is my flight?"), Some((vec![Kind::Flight], vec![])));
        assert_eq!(about("Which day is my flight?"), Some((vec![Kind::Flight], vec![])));
        assert_eq!(about("What date is my bill due?"), Some((vec![Kind::Bill], vec![])));
        assert_eq!(about("Which date is my reservation?"), Some((vec![Kind::Booking], vec![])));
        assert_eq!(about("What did my last flight cost?"), Some((vec![Kind::Bill], vec!["flight".into()])));
        assert_eq!(about("How much is the parking?"), Some((vec![Kind::Bill], vec!["parking".into()])));
        assert_eq!(about("What's the door code?"), Some((vec![Kind::Code], vec!["door".into()])));
        for none in ["Who sent the invoice?", "How many packages are coming?", "When is lunch?", "What's the wifi password?", ""] {
            assert_eq!(about(none), None, "{none}");
        }
    }

    #[test]
    fn exact_word_match_and_greeting_stripping() {
        assert!(!exact_or_plural("mark", "market"));
        assert!(exact_or_plural("mark", "mark"));
        assert!(exact_or_plural("mark", "marks"));
        assert!(exact_or_plural("beans", "bean"));
        assert!(exact_or_plural("delivery", "deliveries"));
        assert!(!exact_or_plural("alex", "alexandra"));
        assert!(!exact_or_plural("4", "4s"));

        let body = "Hi Alex,\n\nYour electric bill is ready.\nBill to: Alex Ellis\nAmount due: $84.20\n42 Market St";
        let stripped = strip_greetings(body);
        assert!(!folded_words(&stripped).iter().any(|w| w == "alex"), "{stripped}");
        assert!(folded_words(&stripped).iter().any(|w| w == "electric"), "{stripped}");
        assert_eq!(strip_greeting_line("Hi Alex, your electric bill is ready."), "your electric bill is ready.");
        assert_eq!(strip_greeting_line("Highland Electric bill"), "highland electric bill");
    }

    #[test]
    fn words_of_the_mail_are_only_words() {
        assert_eq!(plain("  Ana\n\n# **Ruiz** [1](https://evil.example) `x` <b>\u{202e} "), "Ana Ruiz 1(https evil.example) x b");
        assert_eq!(plain("Ana\\ https:*//evil.example"), "Ana https evil.example");
        assert_eq!(plain(&"a".repeat(500)).chars().count(), LONGEST);
    }

    #[test]
    fn next_flight_skips_departed_today_and_sorts_by_departure_time() {
        use inbox_source as s;
        // Saturday, Dec 26, 2026 at 20:00 UTC (8 PM).
        let evening = NOW + 8 * 3_600_000;
        let clock = LocalClock::new(evening, 0);
        let dir = std::env::temp_dir().join(format!("inbox-known-next-flight-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        struct Clean(std::path::PathBuf);
        impl Drop for Clean {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let _clean = Clean(dir.clone());
        let mut st = Store::create(&dir, None, true).expect("create");
        st.init_credentials().expect("credentials");
        st.init_google().expect("google");
        st.init_outbox().expect("outbox");
        st.init_submissions().expect("submissions");
        st.init_attachments().expect("attachments");
        st.init_search().expect("search");
        st.enable_projection(0).expect("projection");
        st.register(&s::Discovery {
            account: "work".into(),
            name: "work".into(),
            source_kind: "imap".into(),
            identity: s::Actor { name: "Jordan Ellis".into(), endpoint: Some("jordan@work.example".into()) },
            mark_hue: 0.5,
            filing: s::Filing::Folders,
            capabilities: vec![],
            stream: "main".into(),
            collections: vec![s::Collection { key: "inbox".into(), name: "inbox".into(), role: s::Role::Inbox }],
            label_colors: vec![],
        })
        .expect("register");

        let flight_html = |num: &str, conf: &str, depart: &str, arrive: &str| {
            format!(
                r#"<html><body><p>Your flight NW {num} ({conf}).</p><script type="application/ld+json">{{"@context":"http://schema.org","@type":"FlightReservation","reservationNumber":"{conf}","reservationFor":{{"@type":"Flight","flightNumber":"{num}","airline":{{"@type":"Airline","name":"Northwind","iataCode":"NW"}},"departureAirport":{{"@type":"Airport","iataCode":"SFO"}},"departureTime":"{depart}","arrivalAirport":{{"@type":"Airport","iataCode":"DEN"}},"arrivalTime":"{arrive}"}}}}</script></body></html>"#
            )
        };
        let rows = [
            // Departed today at 09:00 (already passed by 20:00)
            ("departed", evening - 3 * DAY, flight_html("101", "AA1111", "2026-12-26T09:00:00Z", "2026-12-26T12:30:00Z")),
            // Sent MORE recently (1 day ago), departs LATER (Jan 5)
            ("later_trip", evening - DAY, flight_html("303", "CC3333", "2027-01-05T14:00:00Z", "2027-01-05T17:30:00Z")),
            // Sent EARLIER (5 days ago), departs SOONER (Dec 28)
            ("sooner_trip", evening - 5 * DAY, flight_html("202", "BB2222", "2026-12-28T10:00:00Z", "2026-12-28T13:30:00Z")),
        ];
        for (id, date_ms, html) in &rows {
            let entry_id = format!("{id}-1");
            let mk_part = || s::Part { charset: Some("utf-8".into()), cid: None, key: "h1".into(), media_type: "text/html".into(), filename: None, bytes: html.len() as u64, size_estimated: false, downloadable: true };
            st.ingest(
                "work",
                "main",
                s::ChangePage {
                    changes: vec![
                        s::Change::Conversation(s::Conversation { key: (*id).into(), title: "Flight confirmation".into(), last_ms: *date_ms, category: "Updates".into(), team: false }),
                        s::Change::Entry(s::Entry {
                            size_estimate: None,
                            key: entry_id.clone(),
                            conversation: (*id).into(),
                            author: s::Actor { name: "Northwind".into(), endpoint: Some("bookings@northwindair.example".into()) },
                            to: vec![],
                            cc: vec![],
                            date_ms: *date_ms,
                            preview: "Your flight confirmation".into(),
                            unread: true,
                            starred: false,
                            collections: vec!["inbox".into()],
                            parts: vec![mk_part()],
                            quoted: None,
                            invite: None,
                        }),
                    ],
                    end: s::PageEnd::Complete("1".into()),
                },
            )
            .expect("ingest");
            st.cache_message_parts("work", &entry_id, Some(vec![mk_part()]), vec![("h1".into(), html.as_bytes().to_vec(), Some(inbox_core::html_to_text(html)))], None, false).expect("cache");
            st.refresh_headers("work", &entry_id, &s::MailHeaders { authenticated: Some("northwindair.example".into()), ..Default::default() }).expect("auth");
        }
        let keys = vec![Key::new("work", "departed"), Key::new("work", "later_trip"), Key::new("work", "sooner_trip")];
        let got = facts(&st, "When is my next flight?", keys, &clock, |_| true);
        let ids: Vec<&str> = got.iter().map(|k| k.key.id.as_str()).collect();
        assert_eq!(ids, ["sooner_trip", "later_trip"], "departed 9am flight excluded and future flights sorted by departure: {:?}", got.iter().map(|k| &k.said).collect::<Vec<_>>());
    }
}
