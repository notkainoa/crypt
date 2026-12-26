//! Mail with a day still to come in it: a parcel on its way, a train on Friday, a table on the 20th,
//! a bill due on the 5th. It stands first under its sender's row, with its day, and what is done to
//! all of a sender's mail leaves it.
//!
//! What the app already read out of a mail (its `HeroFact`, its deadline) is asked first. Most
//! bookings are plain words, though, so their subject and first lines are read here too, and only
//! where they speak of something the person has: "your tickets for 2 May", never "book by 2 May".
//!
//! A bill is not over once its day has passed: that is when it matters most. It stands until a mail
//! from the same place says it's paid, and where it can't be told whether something due is a bill,
//! it is taken for one.
//!
//! It is a reading of words and misses some; a mail it misses is one among the rest, as it was.
use crate::ai::{asks::collects_itself, preextract::{day_named, days_ahead, extract_amounts}};
use inbox_api::{Ahead, HeroFact, HeroPackageStage as Stage, HeroTotalKind};
use inbox_core::{LocalClock, time::DAY_MS};
use inbox_store::{Result, Store, fold::{Key2, Slot}};
use std::collections::{BTreeSet, HashMap, HashSet};

/// How long a parcel that names no day is looked out for after it was sent.
const PARCEL_DAYS: i64 = 7;
/// How long a parcel that should have come, and hasn't been said to, is still looked out for.
const LATE_DAYS: i64 = 5;
/// Mail older than this isn't read for a day to come.
const READ_MS: i64 = 400 * DAY_MS;

/// One mail's own reading, under the net: what can't be read has nothing to come that is known, and all the
/// others keep theirs. `what`: what is asked of it.
fn one<T>(s: &Slot, what: &str, read: impl FnOnce() -> T) -> Option<T> {
    inbox_core::caught::once(|| ("ahead", what, &s.key.0, &s.key.1, &s.subject, &s.preview, s.date), || {
        crate::break_on_purpose("ahead", &s.preview);
        read()
    })
}

/// Which of `slots` have something still to come, and when. `asks` are those whose own deadline counts: an
/// advert's "order by 20 December" is no plan of the person's.
pub(crate) fn ahead(st: &Store, slots: &[Slot], asks: impl Fn(&Slot) -> bool, clock: &LocalClock) -> Result<HashMap<Key2, Ahead>> {
    let recent: Vec<&Slot> = slots.iter().filter(|s| clock.now_ms - s.date < READ_MS).collect();
    let keys: Vec<Key2> = recent.iter().map(|s| s.key.clone()).collect();
    let facts = st.day_facts(&keys)?;
    // A parcel's last word is its newest mail's: "delivered" settles the "shipped" before it.
    let mut last: HashMap<&str, i64> = HashMap::new();
    for s in &recent {
        if let Some(HeroFact::Package { number: Some(n), .. }) = facts.get(&s.key).and_then(|f| f.hero.as_ref()) {
            let at = last.entry(n).or_insert(s.date);
            *at = (*at).max(s.date);
        }
    }
    let (paid, told_again) = paid_and_told_again(st, &recent, &facts)?;
    Ok(recent
        .into_iter()
        .filter_map(|s| one(s, "day", || {
            let f = facts.get(&s.key);
            let hero = f.and_then(|f| f.hero.as_ref());
            if let Some(HeroFact::Package { number: Some(n), .. }) = hero
                && last.get(n.as_str()).is_some_and(|at| *at > s.date)
            {
                return None;
            }
            if told_again.contains(&s.key) {
                return None;
            }
            if is_bill(s, hero) {
                return if paid.contains(&s.key) { None } else { bill(s, f, clock).map(|w| (s.key.clone(), w)) };
            }
            let when = match hero.and_then(|h| to_come(h, s.date, clock)) {
                Some(known) => known,
                None => {
                    let due = f.and_then(|f| f.due).filter(|_| asks(s) && !none_of_it(s)).map(|(ms, whole)| if whole { ms.div_euclid(DAY_MS) } else { day_of(clock, ms) }).filter(|d| *d >= clock.today());
                    due.map(Ahead::Day).or_else(|| said(s, clock)).or_else(|| hero.is_some_and(|h| on_its_way(h, s.date, clock)).then_some(Ahead::Coming))
                }
            };
            when.map(|w| (s.key.clone(), w))
        }).flatten())
        .collect())
}

/// Cleanup's groups without what one button shouldn't take: mail that needs the person, and mail
/// with a day still to come.
pub(crate) fn sender_groups(st: &Store, limit: usize, clock: &LocalClock) -> Result<Vec<inbox_api::SenderGroup>> {
    let home = st.home_sections()?;
    let mut keep: HashSet<Key2> = ahead(st, &st.inbox_slots()?, |s| home.contains_key(&s.key), clock)?.into_keys().collect();
    keep.extend(home.into_iter().filter(|(_, section)| section == inbox_api::HomeSection::NeedsYou.slug()).map(|(k, _)| k));
    st.sender_groups(limit, &keep)
}

/// Whether something is to be paid, or due: an invoice, or words that say so. Not one that pays
/// itself or says it has been paid, and not an offer.
fn is_bill(s: &Slot, hero: Option<&HeroFact>) -> bool {
    let text = said_text(s);
    let named = match hero {
        Some(HeroFact::Total { kind: HeroTotalKind::Invoice, .. }) => true,
        Some(HeroFact::Total { .. } | HeroFact::Code { .. } | HeroFact::Package { .. } | HeroFact::Flight { .. } | HeroFact::Booking { .. }) => false,
        None => (due(&text) || has(&text, BILL)) && !none_of_it(s),
    };
    named && !has(&text, PAID) && !collects_itself(&text)
}

/// When a bill is due: the day its facts or its words give, passed or not.
fn bill(s: &Slot, f: Option<&inbox_store::fold::DayFacts>, clock: &LocalClock) -> Option<Ahead> {
    let hero = f.and_then(|f| f.hero.as_ref());
    if let Some(HeroFact::Total { due: Some(w), .. }) = hero {
        return Some(Ahead::Due(w.ms.div_euclid(DAY_MS)));
    }
    if let Some((ms, whole)) = f.and_then(|f| f.due) {
        return Some(Ahead::Due(if whole { ms.div_euclid(DAY_MS) } else { day_of(clock, ms) }));
    }
    let sent = jiff::Timestamp::from_millisecond(s.date).ok()?.to_zoned(inbox_core::time::zone());
    let first = day_of(clock, s.date);
    let (words, days) = days_at(&said_text(s), &sent, first);
    let later: Vec<_> = days.iter().filter(|(_, d, _)| *d >= first).collect();
    // A letter names other days too: its own date, the month it is for. Only one said to be its day
    // is claimed: "due 5 November", "must be received by January 5".
    let tied = |at: usize| words[at.saturating_sub(4)..at].iter().any(|w| BY_WHEN.contains(&w.as_str()));
    match later.iter().filter(|(at, _, _)| tied(*at)).map(|(_, d, sure)| (*d, *sure)).min() {
        Some((d, true)) => Some(Ahead::Due(d)),
        // Two readings of its day, or none that is said to be it: due, whenever that is.
        Some(_) => Some(Ahead::ToPay),
        None if !later.is_empty() => Some(Ahead::ToPay),
        // No day at all: an invoice stands all the same, mail that only has the word doesn't.
        None => hero.is_some().then_some(Ahead::ToPay),
    }
}

/// Where a mail comes from: its sender's own domain.
fn place(s: &Slot) -> Option<String> {
    s.address.rsplit_once('@').map(|(_, host)| inbox_domain::registrable(host).unwrap_or_else(|| host.to_owned()))
}

/// Run one `later_from` pass for both paid-bill and parcel-update checks instead of scanning the
/// last 400 days twice.
fn paid_and_told_again(
    st: &Store,
    mail: &[&Slot],
    facts: &HashMap<Key2, inbox_store::fold::DayFacts>,
) -> Result<(HashSet<Key2>, HashSet<Key2>)> {
    let hero = |s: &Slot| facts.get(&s.key).and_then(|f| f.hero.as_ref());
    let bills: Vec<(&Slot, String)> = mail.iter().filter(|s| one(s, "bill", || is_bill(s, hero(s))).unwrap_or(false)).filter_map(|s| Some((*s, place(s)?))).collect();
    let parcels: Vec<(&Slot, &HeroFact, String)> = mail
        .iter()
        .filter_map(|s| Some((*s, facts.get(&s.key)?.hero.as_ref()?, place(s)?)))
        .filter(|(_, h, _)| matches!(h, HeroFact::Package { stage, .. } if *stage != Stage::Delivered))
        .collect();
    let since = bills.iter().map(|(s, _)| s.date).chain(parcels.iter().map(|(s, _, _)| s.date)).min();
    let Some(since) = since else { return Ok((HashSet::new(), HashSet::new())) };
    let domains: BTreeSet<String> = bills.iter().map(|(_, d)| d.clone()).chain(parcels.iter().map(|(_, _, d)| d.clone())).collect();
    let later = st.later_from(&domains, since)?;
    Ok((paid_with(&bills, facts, &later), told_again_with(&parcels, &later)))
}

/// The parcels among `mail` that a later mail from the same place tells of, wherever that one is by
/// now: only the last word on a parcel is still to come, and "delivered" is the end of it.
fn told_again_with(parcels: &[(&Slot, &HeroFact, String)], later: &[inbox_store::fold::Later]) -> HashSet<Key2> {
    let here = |a: &Slot, d: &str| parcels.iter().filter(|(s, _, at)| at == d && s.key.0 == a.key.0).count();
    parcels
        .iter()
        .filter(|(s, h, d)| one(s, "told", || later.iter().filter(|l| l.account == s.key.0 && l.domain == *d && l.date > s.date).any(|l| same_parcel(s, h, l, here(s, d) == 1))).unwrap_or(false))
        .map(|(s, _, _)| s.key.clone())
        .collect()
}

/// Whether `later` is about the parcel of `s`: they share a number. One that says "delivered" and
/// gives none is, where there is only one it can be about (`only`).
fn same_parcel(s: &Slot, hero: &HeroFact, later: &inbox_store::fold::Later, only: bool) -> bool {
    let (HeroFact::Package { number: mine, .. }, Some(HeroFact::Package { number, stage, .. })) = (hero, &later.hero) else { return false };
    let mut ours = references(&format!("{} {}", s.subject, s.preview));
    ours.extend(mine.as_deref().map(str::to_lowercase));
    let mut its = references(&format!("{} {}", later.subject, later.preview));
    its.extend(number.as_deref().map(str::to_lowercase));
    if its.is_empty() { only && *stage == Stage::Delivered } else { !ours.is_disjoint(&its) }
}

/// The numbers a text gives for something: "SW-7741", "990412781GB", "40918837". Not a time, a
/// date, an amount or a web address.
fn references(text: &str) -> BTreeSet<String> {
    let word = |w: &str| {
        let w = w.trim_matches(|c: char| !c.is_alphanumeric());
        let digits = w.chars().filter(char::is_ascii_digit).count();
        let plain = w.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
        let named = w.len() >= 5 && digits >= 3 && w.chars().any(|c| c.is_ascii_alphabetic());
        (plain && (named || digits >= 8 && digits == w.len())).then(|| w.to_lowercase())
    };
    text.split_whitespace().filter_map(word).collect()
}

/// The bills among `mail` that a later mail from the same place says are paid: a receipt, or thanks
/// for the payment, with the same reference or the same amount. Without either it can't be told
/// which bill it is about, and none is taken for paid.
fn paid_with(bills: &[(&Slot, String)], facts: &HashMap<Key2, inbox_store::fold::DayFacts>, later: &[inbox_store::fold::Later]) -> HashSet<Key2> {
    let hero = |s: &Slot| facts.get(&s.key).and_then(|f| f.hero.as_ref());
    let figures = |t: &str| -> String { t.chars().filter(char::is_ascii_digit).collect() };
    bills
        .iter()
        .filter(|(s, domain)| one(s, "paid", || {
            let (amount, reference) = match hero(s) {
                Some(HeroFact::Total { amount, reference, .. }) => (Some(amount.clone()), reference.clone()),
                _ => (extract_amounts(&format!("{} {}", s.subject, s.preview)).into_iter().next(), None),
            };
            later.iter().filter(|l| l.account == s.key.0 && l.domain == *domain && l.date > s.date).any(|l| {
                let text = format!("{} . {}", l.subject, l.preview);
                let receipt = match &l.hero {
                    Some(HeroFact::Total { kind: HeroTotalKind::Receipt, amount, reference, .. }) => Some((Some(amount.as_str()), reference.as_deref())),
                    _ => has(&lower(&text), PAID).then_some((None, None)),
                };
                receipt.is_some_and(|(its_amount, its_reference)| {
                    let same_reference = reference.as_deref().filter(|r| r.len() > 3).is_some_and(|r| its_reference == Some(r) || text.contains(r));
                    let same_amount = amount.as_deref().map(figures).filter(|a| !a.is_empty()).is_some_and(|a| its_amount.is_some_and(|x| figures(x) == a) || extract_amounts(&text).iter().any(|x| figures(x) == a));
                    // Two references that differ are two bills, whatever they cost.
                    same_reference || same_amount && !matches!((reference.as_deref(), its_reference), (Some(x), Some(y)) if x != y)
                })
            })
        }).unwrap_or(false))
        .map(|(s, _)| s.key.clone())
        .collect()
}

/// A parcel that names no day itself, sent off and not there yet.
fn on_its_way(hero: &HeroFact, sent: i64, clock: &LocalClock) -> bool {
    matches!(hero, HeroFact::Package { stage: Stage::Shipped | Stage::Problem, .. }) && clock.today() - day_of(clock, sent) < PARCEL_DAYS
}

/// When what the mail is about is still to come, where the mail's own facts say (None: its words
/// may). A day counts until it is over.
fn to_come(hero: &HeroFact, sent: i64, clock: &LocalClock) -> Option<Option<Ahead>> {
    // (A wall time is kept as if it were Greenwich's, so its day is the sender's own.)
    let day = |w: &inbox_api::HeroWall| w.ms.div_euclid(DAY_MS);
    let on = |d: i64| (d >= clock.today()).then_some(Ahead::Day(d));
    // From one day to another: the first until it comes, then the last.
    let from = |a: &Option<inbox_api::HeroWall>, b: &Option<inbox_api::HeroWall>| {
        let (a, b) = (a.as_ref().or(b.as_ref()).map(day)?, b.as_ref().or(a.as_ref()).map(day)?);
        Some(on(a).or(on(b)))
    };
    let since = clock.today() - day_of(clock, sent);
    match hero {
        HeroFact::Package { stage: Stage::Delivered, .. } => Some(None),
        // (No mail has said it came, so it's late, not over.)
        HeroFact::Package { arrives: Some(w), .. } => Some(on(day(w)).or((clock.today() - day(w) <= LATE_DAYS).then_some(Ahead::Coming))),
        HeroFact::Package { stage: Stage::OutForDelivery, .. } => Some((since <= LATE_DAYS).then_some(Ahead::Coming)),
        // (Its words may name the day.)
        HeroFact::Package { .. } => None,
        HeroFact::Flight { departs, arrives, .. } => from(departs, arrives),
        HeroFact::Booking { starts, ends, .. } => from(starts, ends),
        // A receipt can be for a ticket: its words say. (An invoice that isn't paid is `bill`'s.)
        HeroFact::Total { kind: HeroTotalKind::Invoice | HeroTotalKind::Receipt, .. } => None,
        HeroFact::Total { .. } | HeroFact::Code { .. } => Some(None),
    }
}

/// Something the person has or has to do, in lower case; a word of its own at its start.
const HAS: &[&str] = &[
    "your ticket", "e-ticket", "ticket confirmation", "boarding pass", "your flight", "your train", "your trip", "trip confirmation", "trip reminder", "departs", "itinerary", "your stay", "your table for", "your table at",
    "check-in opens", "appointment", "is confirmed for", "your visit", "your booking", "booking confirm", "booked", "reserved", "reservation", "reserving", "see you", "signing up", "signed up", "you're in", "your place", "your spot",
    "your space", "you a spot", "hold is ready", "hold shelf", "holds shelf", "held for you", "held through", "held until", "hold expires", "ready for pickup", "ready to collect", "ready for collection", "redelivery is",
    "delivery is scheduled", "estimated delivery", "expect to deliver", "will arrive", "should arrive", "arriving", "on its way", "reach you", "pick up", "pickup:", "drop off", "technician",
    "we'll take this", "we'll charge", "renews", "will renew", "renewal", "expires in", "about to expire", "runs out", "trial", "scheduled for", "you've scheduled", "will be off", "summon", "request was accepted", "time off",
    "enrollment ends", "enrolment ends", "reminder", "confirmed", "know before you go", "schedule update", "loads on", "dismissal", "tomorrow:", "tomorrow,",
    "réservation", "billet", "rendez-vous", "confirmation de", "reserva", "su cita", "tu cita", "confirmación", "bilhete", "confirmação", "buchung", "buchungsbestätigung", "reservierung", "reservierungsbestätigung", "ihr termin", "terminbestätigung", "fahrkarte",
    "prenotazione", "biglietti", "biglietto", "reservering", "boeking", "genoteerd",
];
/// Said in its subject, none of that is to come for them: an offer (its days are the shop's), a
/// thing called off or over, news for everyone.
const NOT: &[&str] = &[
    "% off", "book now", "sale", "from just", "save up", "last chance", "deal", "discount", "offer", "from $", "from £", "from €", "half-price", "half price", "free shipping", "cancel", "declined", "how was", "how did", "thanks for coming",
    "waitlist", "waiting list", "review", "survey", "digest", "bulletin", "recording", "privacy", "policies", "our policy", "policy update", "terms", "posting dates", "fares", "prices", "rates", "webinar", "what's on", "newsletter",
    "received your", "has been renewed", "been approved", "was approved",
];

/// Words of a bill.
const BILL: &[&str] = &["your bill", "bill is ready", "new bill", "invoice", "amount due", "balance due", "payment due", "past due", "overdue", "unpaid", "please pay", "to pay by", "rechnung", "facture", "factura", "fattura", "factuur", "fatura"];
/// What stands shortly before the day something is due.
const BY_WHEN: &[&str] = &["due", "by", "before", "until", "within", "deadline", "fällig", "zahlbar", "bis", "avant", "échéance", "antes", "vence", "vencimiento", "entro", "scadenza", "uiterlijk", "até"];
/// That it has been paid.
const PAID: &[&str] = &["payment received", "received your payment", "thank you for your payment", "thanks for your payment", "has been paid", "was paid", "paid in full", "payment confirmed", "payment successful", "payment was successful", "nothing to pay", "nothing is due", "zahlung erhalten", "paiement reçu", "pago recibido", "pagamento ricevuto"];

/// The day `t` falls on where the person is.
fn day_of(clock: &LocalClock, t: i64) -> i64 {
    LocalClock { now_ms: t, ..*clock }.today()
}
/// Whether `text` has one of `words`, at the start of a word ("15% off" has "% off").
fn has(text: &str, words: &[&str]) -> bool {
    words.iter().any(|w| text.match_indices(w).any(|(at, _)| !w.starts_with(char::is_alphanumeric) || !text[..at].ends_with(char::is_alphanumeric)))
}
/// "Due 21 December", "amount due": not "due to the snow".
fn due(text: &str) -> bool {
    text.match_indices("due").any(|(at, w)| {
        let after = &text[at + w.len()..];
        !text[..at].ends_with(char::is_alphanumeric) && !after.starts_with(char::is_alphanumeric) && !after.starts_with(" to ")
    })
}
fn lower(s: &str) -> String {
    s.to_lowercase().replace('\u{2019}', "'")
}
/// Its subject and first lines, in lower case.
fn said_text(s: &Slot) -> String {
    format!("{} . {}", lower(&s.subject), lower(&s.preview))
}
fn none_of_it(s: &Slot) -> bool {
    has(&lower(&s.subject), NOT)
}

/// The soonest day still to come that its subject or first lines name, for something the person has.
/// A day that could be either of two (03/01/2027) is still to come, and none is claimed.
fn said(s: &Slot, clock: &LocalClock) -> Option<Ahead> {
    let text = said_text(s);
    if none_of_it(s) || !has(&text, HAS) {
        return None;
    }
    let sent = jiff::Timestamp::from_millisecond(s.date).ok()?.to_zoned(inbox_core::time::zone());
    days_named(&text, &sent, day_of(clock, s.date)).into_iter().filter(|(d, _)| *d >= clock.today()).map(|(d, sure)| if sure { Ahead::Day(d) } else { Ahead::Coming }).min()
}

/// The same date a year on.
fn next_year(day: i64) -> Option<i64> {
    let date = jiff::civil::date(1970, 1, 1).checked_add(jiff::Span::new().days(day)).ok()?.checked_add(jiff::Span::new().years(1)).ok()?;
    Some(inbox_core::time::days_from_civil(i64::from(date.year()), date.month().unsigned_abs().into(), date.day().unsigned_abs().into()))
}

const WEEKDAYS: &[&str] = &["monday", "tuesday", "wednesday", "thursday", "friday", "saturday", "sunday"];

/// Every day a text names, in a mail sent at `sent`, which is day `first`: "29 December",
/// "Dec 16-18" (both), "12/28/2026", "2027-01-11", "tomorrow", "on Friday", "Saturday the 19th",
/// "in 6 days". With each, whether it can be only that day.
fn days_named(text: &str, sent: &jiff::Zoned, first: i64) -> Vec<(i64, bool)> {
    days_at(text, sent, first).1.into_iter().map(|(_, day, sure)| (day, sure)).collect()
}
/// The same, with the text's words, and which of them each day starts at.
fn days_at(text: &str, sent: &jiff::Zoned, first: i64) -> (Vec<String>, Vec<(usize, i64, bool)>) {
    let mut words: Vec<&str> = vec![];
    // Where a span ends: the word after its first day, to be read in that one's place.
    let mut spans: Vec<(usize, &str)> = vec![];
    let small = |w: &str| (1..=2).contains(&w.len()) && w.bytes().all(|c| c.is_ascii_digit());
    for w in text.split_whitespace() {
        let core = w.trim_matches(|c: char| !c.is_alphanumeric());
        match core.split_once(['-', '\u{2013}']) {
            Some((a, b)) if small(a) && small(b) => {
                spans.push((words.len(), b));
                words.push(a);
            }
            // "15th", "the 3rd".
            _ => words.push(["st", "nd", "rd", "th"].iter().find_map(|e| core.strip_suffix(e)).filter(|n| small(n)).unwrap_or(core)),
        }
    }
    let at = |words: &[&str], i: usize| -> Option<(i64, bool)> {
        let w = words[i];
        let next = |n: usize| words.get(i + n).copied().unwrap_or_default();
        // "Due back last Saturday" is over.
        if WEEKDAYS.contains(&w) && i > 0 && words[i - 1] == "last" {
            return None;
        }
        if let Some(weekday) = WEEKDAYS.iter().position(|d| *d == w) {
            // "Friday, 5 March", "Friday, March 5": the date says which Friday.
            if (1..=2).any(|n| day_named(&words[(i + n).min(words.len())..words.len().min(i + n + 4)].join(" "), sent).is_some()) {
                return None;
            }
            if next(1) == "the"
                && small(next(2))
                && let Ok(n) = next(2).parse::<i8>()
            {
                // The next such day that is the 19th.
                let fits = |ahead: &i64| {
                    let day = sent.date().checked_add(jiff::Span::new().days(*ahead));
                    day.is_ok_and(|d| d.day() == n && usize::try_from(d.weekday().to_monday_zero_offset()).is_ok_and(|w| w == weekday))
                };
                return (0..400).find(fits).map(|n| (first + n, true));
            }
        }
        if matches!(w, "today" | "tomorrow" | "tonight") || WEEKDAYS.contains(&w) {
            return days_ahead(w, sent).map(|n| (first + n, true));
        }
        if w == "in" && small(next(1)) && matches!(next(2), "day" | "days") {
            return next(1).parse::<i64>().ok().map(|n| (first + n, true));
        }
        // All in figures, the day and the month either way round: gone once the later one is.
        let parts: Vec<i16> = w.split(['/', '.']).filter_map(|p| p.parse().ok()).collect();
        if let [a, b, y @ 2000..=2100] = parts[..] {
            let day = |m: i16, d: i16| -> Option<i64> {
                jiff::civil::Date::new(y, i8::try_from(m).ok()?, i8::try_from(d).ok()?).ok()?;
                Some(inbox_core::time::days_from_civil(i64::from(y), m.unsigned_abs().into(), d.unsigned_abs().into()))
            };
            return match (day(a, b), day(b, a)) {
                (Some(x), Some(y)) => Some((x.max(y), x == y)),
                (x, y) => x.or(y).map(|d| (d, true)),
            };
        }
        let phrase = &words[i..words.len().min(i + 4)];
        let day = day_named(&phrase.join(" "), sent)?.div_euclid(DAY_MS);
        // No year said, and months before the mail: a stay in August booked in December is next
        // August's.
        let year_said = phrase.iter().any(|w| w.len() >= 4 && w.starts_with("20"));
        Some((if !year_said && first - day > 90 { next_year(day)? } else { day }, true))
    };
    let mut out: Vec<(usize, i64, bool)> = (0..words.len()).filter_map(|i| at(&words, i).map(|(day, sure)| (i, day, sure))).collect();
    for (i, end) in spans {
        words[i] = end;
        out.extend((i.saturating_sub(1)..=i).filter_map(|j| at(&words, j).map(|(day, sure)| (j, day, sure))));
    }
    (words.into_iter().map(str::to_owned).collect(), out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Thursday 17 December 2026, 10:00 where the person is, and `days` later.
    fn at(days: i64) -> i64 {
        jiff::civil::date(2026, 12, 17).at(10, 0, 0, 0).to_zoned(inbox_core::time::zone()).expect("a time").timestamp().as_millisecond() + days * DAY_MS
    }
    fn mail(subject: &str, preview: &str) -> Slot {
        Slot { key: ("a".into(), subject.into()), date: at(0), subject: subject.into(), preview: preview.into(), ..Slot::default() }
    }
    fn wall(day: i8, hour: i8) -> Option<inbox_api::HeroWall> {
        Some(inbox_api::HeroWall { ms: jiff::civil::date(2026, 12, day).at(hour, 0, 0, 0).to_zoned(jiff::tz::TimeZone::UTC).expect("a time").timestamp().as_millisecond(), date_only: hour == 0 })
    }

    #[test]
    fn what_the_person_has_booked_is_ahead_until_its_day_is_over() {
        // (the mail, the last day it's still ahead)
        for (subject, preview, last) in [
            ("Booking confirmed: K2P9", "Thank you for booking. AW 218 to Lisbon, 3 January, 09:45. Online check-in opens 24 hours before.", 17),
            ("Your tickets for 24 December", "Doors open at 19:00.", 7),
            ("Your appointment on 21 December is confirmed", "We see you at 8:15.", 4),
            ("E-ticket confirmation: Dec 23 Train #408", "Departing 09:15am.", 6),
            ("Booking confirmed \u{2013} Jan 16-18 (#AH9012)", "We look forward to welcoming you.", 32),
            ("Ticket confirmation: The Third Man (Sun Dec 20, 4:00 PM)", "Row G.", 3),
            ("Class booking confirmed", "You\u{2019}re booked for Thursday mobility.", 7),
            ("Your hold is ready for pickup", "It will be held through Saturday, then goes back.", 2),
            ("Parking reserved, ref PR-60318", "Drive in: 20/12/2026, 14:30.", 3),
            ("Your personal access token is about to expire", "It will expire in 7 days.", 7),
            ("Je huurfietsen staan klaar op 24 januari", "We hebben dit voor je genoteerd.", 38),
            ("Winter concert: your 2 tickets", "Thank you for reserving seats. Tuesday 22 December, 6:00pm.", 5),
            ("Room Reserved: Boardroom 4B on Tue, Dec 22 (1:00 PM)", "Hi, your meeting room.", 5),
            ("Confirmation de séjour \u{2014} 6 janvier", "Nous sommes ravis.", 20),
            ("Trip reminder", "Train #408 departs on December 23 at 9:15am.", 6),
            ("Delivery instructions updated", "Redelivery is scheduled for tomorrow between 10 AM and 4 PM.", 1),
        ] {
            let m = mail(subject, preview);
            assert!(said(&m, &LocalClock::system(at(last))).is_some(), "{subject}: still ahead on day {last}");
            assert_eq!(said(&m, &LocalClock::system(at(last + 1))), None, "{subject}: over the day after");
        }
    }

    #[test]
    fn an_offer_a_receipt_and_a_talk_of_days_are_not() {
        for (subject, preview) in [
            ("Book January weekend trips for $19 each way", "Travel until January 30."),
            ("20% off your next trip", "Your trip is waiting. Book by December 31."),
            ("Running low? Here's 15% off", "Your order can be on its way by December 20."),
            ("Last chance: your seat awaits", "Sale ends December 24."),
            ("Your November statement is available", "November 1 to December 31."),
            ("How did we do?", "Your ticket #4410 was marked resolved."),
            ("Your table lamp has shipped", "It left on Saturday."),
            ("Cancelled: your appointment on 21 December", "We have taken it out of the diary."),
            ("How was your trip?", "Tell us by December 30."),
            ("Your reservation request was declined", "Duarte can't host you from February 13 to 20."),
            ("Backup finished", "The next one runs on Saturday."),
        ] {
            assert_eq!(said(&mail(subject, preview), &LocalClock::system(at(0))), None, "{subject}");
        }
    }

    /// When a bill is due that nothing says is paid, as `ahead` has it on day `on`.
    fn due_on(s: &Slot, on: i64) -> Option<i64> {
        let clock = LocalClock::system(at(on));
        if !is_bill(s, None) {
            return None;
        }
        match bill(s, None, &clock) {
            Some(Ahead::Due(d)) => Some(d - LocalClock::system(at(0)).today()),
            Some(Ahead::ToPay) => Some(-1),
            _ => None,
        }
    }

    #[test]
    fn a_bill_stands_after_its_day_has_passed() {
        for (subject, preview, day) in [
            ("Your bill: \u{a3}96.42, due December 21", "Your latest electricity bill is ready to view.", 4),
            ("Utility bill available: account 60-22914", "Amount due: $148.77 Due date: 12/28/2026", 11),
            // It can't be told whether that is a bill: it stands as one.
            ("Items due soon", "The Salt Roads is due back on 19 December.", 2),
            ("Invoice 7720", "Please pay by 05/01/2027.", -1),
        ] {
            let m = mail(subject, preview);
            assert_eq!([due_on(&m, 0), due_on(&m, 40), due_on(&m, 200)], [Some(day); 3], "{subject}");
        }
    }

    /// A letter's own date, the month it is for and a day gone by aren't when it is due.
    #[test]
    fn a_bills_day_is_claimed_only_where_the_mail_says_it_is_due_then() {
        for (subject, preview, day) in [
            ("Final notice", "Notice date: December 17, 2026. Your past-due balance must be received by January 4.", 18),
            ("Final notice", "Notice date: December 17, 2026. Your past-due balance has not been paid.", -1),
            ("Your January account", "Room and care, January 1-31: $900.00. Payment is due by January 3.", 17),
            ("Your January invoice", "Room and care, January 1-31: $900.00.", -1),
            ("Overdue: ladder", "It was due back last Saturday. Somebody has asked for it.", -9),
        ] {
            assert_eq!(due_on(&mail(subject, preview), 0).unwrap_or(-9), day, "{preview}");
        }
    }

    #[test]
    fn what_pays_itself_or_has_been_paid_is_no_bill() {
        for (subject, preview) in [
            ("Thank you for your payment", "We have received \u{a3}96.42 for the bill due December 21."),
            ("Your bill is ready", "\u{a3}14.00, due 5 January. We will take it by Direct Debit, so there's nothing you need to do."),
            ("Trains are late", "Due to the snow, expect delays until December 21."),
            ("50% off everything", "Your order is due by December 21."),
        ] {
            assert_eq!(due_on(&mail(subject, preview), 0), None, "{subject}");
        }
    }

    /// "Shipped" and "out for delivery" are over once a later mail tells of the same parcel; another
    /// parcel's mail, or a time and a date in common, say nothing about it.
    #[test]
    fn only_the_last_word_on_a_parcel_is_still_to_come() {
        let parcel = |stage| HeroFact::Package { stage, carrier: None, item: None, number: None, arrives: None, link: None };
        let shipped = mail("Your parcel SW-7741 has shipped", "It was sent on 2026-12-16 at 09:15.");
        let told = |subject: &str, preview: &str, hero, only| {
            let later = inbox_store::fold::Later { account: "a".into(), domain: "post.example".into(), date: at(1), subject: subject.into(), preview: preview.into(), hero };
            same_parcel(&shipped, &parcel(Stage::Shipped), &later, only)
        };
        for (subject, preview, stage, only, same) in [
            ("Your parcel SW-7741 was delivered", "It is in the porch.", Stage::Delivered, false, true),
            ("Out for delivery", "Parcel sw-7741 comes today.", Stage::OutForDelivery, false, true),
            ("Your parcel SW-8802 was delivered", "Sent on 2026-12-16 at 09:15.", Stage::Delivered, true, false),
            ("Your parcel was delivered", "It is in the porch.", Stage::Delivered, true, true),
            ("Your parcel was delivered", "It is in the porch.", Stage::Delivered, false, false),
            ("Your parcel is out for delivery", "Look out for us.", Stage::OutForDelivery, true, false),
        ] {
            assert_eq!(told(subject, preview, Some(parcel(stage)), only), same, "{subject}, the only one: {only}");
        }
        assert!(!told("How was SW-7741?", "Tell us.", None, true), "no parcel's news at all");
    }

    #[test]
    fn a_parcel_is_ahead_until_it_comes() {
        let parcel = |stage, arrives| HeroFact::Package { stage, carrier: None, item: None, number: None, arrives, link: None };
        let on = |h: &HeroFact, day| to_come(h, at(0), &LocalClock::system(at(day))).expect("the facts say");
        let today = LocalClock::system(at(0)).today();
        let dated = parcel(Stage::Shipped, wall(19, 0));
        assert_eq!([on(&dated, 0), on(&dated, 2)], [Some(Ahead::Day(today + 2)); 2]);
        // Nothing said it came: late for a while, then let go.
        assert_eq!([on(&dated, 3), on(&dated, 7), on(&dated, 8)], [Some(Ahead::Coming), Some(Ahead::Coming), None]);
        let van = parcel(Stage::OutForDelivery, None);
        assert_eq!([on(&van, 0), on(&van, 5), on(&van, 6)], [Some(Ahead::Coming), Some(Ahead::Coming), None]);
        // Sent off, no day in its facts: its words may have one, else it's a week.
        let sent = parcel(Stage::Shipped, None);
        assert_eq!(to_come(&sent, at(0), &LocalClock::system(at(1))), None);
        assert_eq!([6, 7].map(|day| on_its_way(&sent, at(0), &LocalClock::system(at(day)))), [true, false]);
        assert_eq!(on(&parcel(Stage::Delivered, wall(30, 0)), 0), None);
        // A night flight is on the day it leaves until then, and on the day it lands after.
        let flight = HeroFact::Flight { number: "AW 218".into(), airline: None, from: "PDX".into(), to: "LIS".into(), departs: wall(20, 22), arrives: wall(21, 9), confirmation: None, link: None };
        assert_eq!([on(&flight, 3), on(&flight, 4), on(&flight, 5)], [Some(Ahead::Day(today + 3)), Some(Ahead::Day(today + 4)), None]);
    }

    #[test]
    fn the_soonest_day_named_is_the_one_shown() {
        let today = LocalClock::system(at(0)).today();
        let m = mail("Reservation confirmed: the inn (Dec 23-27)", "Free to cancel until December 21.");
        let on = |m: &Slot, day: i64| said(m, &LocalClock::system(at(day))).map(|a| if let Ahead::Day(d) = a { d - today } else { -1 });
        assert_eq!([on(&m, 0), on(&m, 5), on(&m, 7), on(&m, 11)], [Some(4), Some(6), Some(10), None]);
        // Which Friday, which Saturday, as the mail says; and no day claimed that could be two.
        for (preview, day) in [("Friday, March 5, 2027, doors 7pm", 78), ("Saturday the 19th, from 4 pm", 2), ("Saturday the 2nd", 16), ("Saturday, 9 January", 23), ("see you Friday", 1), ("Fecha: 03/01/2027", -1), ("On 22/12/2026", 5), ("Check in on 12 August", 238)] {
            assert_eq!(on(&mail("Your place is reserved", preview), 0), Some(day), "{preview}");
        }
        assert_eq!(said(&mail("Running late", "Due to the snow we close on December 21."), &LocalClock::system(at(0))), None);
    }
}
