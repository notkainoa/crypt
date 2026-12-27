//! Plan virtual segments from the core's first-match queries, date headings and the full scope counts.
//! A row segment fetches just its intersection with the requested page.
pub(crate) mod splits;
use crate::api::*;
use inbox_core::{
    list::{PREVIEW, date_heading},
    model as m,
    time::DAY_MS,
    views::{GroupBy, Presentation, SectionKind, SectionSpec},
};
use inbox_store::{
    Store,
    projection::{self as p, Facet},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    ops::Range,
};
pub(crate) fn scope(q: &ViewQuery) -> &str {
    q.route.scope.mailbox_id()
}
/// The projection scope a list reads its rows from: every inbox's splits (Aplos Home's four
/// tabs) read `@home`, where each row's kind is its Home section; everything else reads its own
/// scope. Actions still name `scope(q)` (which messages of a conversation they take).
pub(crate) fn slot_scope_of(preset: PresetId, mailbox: &str, all: bool) -> &str {
    if preset == PresetId::Splits && mailbox == p::INBOXES && !all { crate::api::HOME_SCOPE } else { mailbox }
}
/// The account whose Home a mailbox's splits are, when it's one account's inbox: they read the same
/// `@home` rows as every inbox's together, held to that account. Read by the mailbox's own rows
/// (each one's kind of mail), an account's Needs you missed what was decided to need the person
/// and held what wasn't.
pub(crate) fn home_account(st: &Store, preset: PresetId, mailbox: &str, all: bool) -> inbox_store::Result<Option<String>> {
    if preset != PresetId::Splits || all || mailbox.starts_with('@') {
        return Ok(None);
    }
    Ok(st.scope_box(mailbox)?.filter(|(_, _, role)| role == "inbox").map(|(account, _, _)| account))
}
/// The rows a mailbox's list reads (`slot_scope_of`), `account` as `home_account` gives it.
pub(crate) fn slots<'a>(st: &Store, preset: PresetId, mailbox: &'a str, all: bool, account: Option<&'a str>, now_ms: i64) -> inbox_store::Result<p::ListScope<'a>> {
    let id = if account.is_some() { crate::api::HOME_SCOPE } else { slot_scope_of(preset, mailbox, all) };
    let mut sc = st.list_scope(id, now_ms)?;
    sc.account = account;
    Ok(sc)
}
/// A tab id as the Splits preset names it (legacy ids resolved), when it is one.
pub(crate) fn split_tab(id: &str) -> Option<&'static str> {
    PresetId::Splits.spec().sections.iter().map(|s| s.id).find(|s| *s == id || crate::api::split_section_id(id) == Some(*s))
}
fn category(c: &str) -> m::Category {
    use m::Category::*;
    match c {
        "Receipts" => Receipts,
        "Deliveries" => Deliveries,
        "Newsletters" => Newsletters,
        "Notifications" => Notifications,
        "Promotions" => Promotions,
        "Social" => Social,
        _ => People,
    }
}
fn add(a: &mut Count, b: &Count) {
    a.total += b.total;
    a.unread += b.unread;
}
struct Group {
    spec: &'static SectionSpec,
    count: Count,
    facets: BTreeSet<Facet>,
    days: BTreeMap<i64, Count>,
}
struct Groups {
    groups: Vec<Group>,
    all: BTreeSet<Facet>,
    days: BTreeMap<i64, Count>,
    total: Count,
}
fn groups(st: &Store, q: &ViewQuery, sc: p::ListScope<'_>) -> Result<Groups, Fault> {
    if !q.preset.is_layout() {
        return Err(Fault::Invalid);
    }
    let mut out = Groups {
        groups: q
            .preset
            .spec()
            .sections
            .iter()
            .map(|spec| Group {
                spec,
                count: Count::default(),
                facets: BTreeSet::new(),
                days: BTreeMap::new(),
            })
            .collect(),
        all: BTreeSet::new(),
        days: BTreeMap::new(),
        total: Count::default(),
    };
    // Evaluate the actual ViewSpec predicate once per aggregate cell, not once per message.
    for bin in st.bins(sc)? {
        let f = bin.facet;
        out.all.insert(f.clone());
        add(&mut out.total, &bin.count);
        add(out.days.entry(bin.day).or_default(), &bin.count);
        if let Some(index) = section(q.preset, &f) {
            let g = &mut out.groups[index];
            g.facets.insert(f);
            add(&mut g.count, &bin.count);
            add(g.days.entry(bin.day).or_default(), &bin.count);
        }
    }
    Ok(out)
}
/// How many conversations an inbox's Needs you holds, as its own list counts them.
pub(crate) fn needs_you(st: &Store, inbox: &str, now_ms: i64) -> inbox_store::Result<Count> {
    let preset = PresetId::Splits;
    let at = preset.spec().sections.iter().position(|s| s.id == inbox_core::views::HOME_NEEDS_YOU);
    let mut count = Count::default();
    let account = home_account(st, preset, inbox, false)?;
    for bin in st.bins(slots(st, preset, inbox, false, account.as_deref(), now_ms)?)? {
        if at.is_some() && section(preset, &bin.facet) == at {
            add(&mut count, &bin.count);
        }
    }
    Ok(count)
}
fn section(preset: PresetId, facet: &Facet) -> Option<usize> {
    let kind = category(&facet.kind);
    preset.spec().sections.iter().position(|s| s.query.matches_kind(&facet.kind, kind, facet.team, facet.invite, facet.fresh))
}
fn filter(group: &BTreeSet<Facet>, all: &BTreeSet<Facet>) -> Option<Vec<Facet>> {
    (group != all).then(|| group.iter().cloned().collect())
}
/// Each account's own addresses: its address and every send-as alias, lowercased.
pub(crate) type Owners = BTreeMap<String, BTreeSet<String>>;
pub(crate) fn owners(st: &Store, accounts: &[p::AccountInfo]) -> Result<Owners, Fault> {
    let mut out = Owners::new();
    for a in accounts {
        let set = out.entry(a.id.clone()).or_default();
        if let Some(v) = &a.address {
            set.insert(v.trim().to_lowercase());
        }
        for i in st.identities(&a.id)? {
            set.insert(i.address.trim().to_lowercase());
        }
    }
    Ok(out)
}
fn first_name(name: &str) -> &str {
    // An address-shaped or one-word name stays whole.
    if name.contains('@') {
        return name;
    }
    name.split_whitespace().next().unwrap_or(name)
}
/// The age range a row's newest message is read for the impostor guard in: under two hours old and
/// no more than 65 minutes ahead (the app shows a code for an hour and accepts a row five minutes
/// ahead; a client's clock may be an hour ahead of the engine's).
const CODE_FRESH: Range<i64> = -65 * 60 * 1000..2 * 60 * 60 * 1000;
/// The words every code phrase in glance.rs's PHRASES has (each has "code" or "password"), plus
/// "otp": a row whose subject and preview have none of them cannot show a sign-in code, so the
/// guard is not asked about it. A necessary condition, never the rule itself.
const CODE_WORDS: &[&str] = &["code", "password", "otp"];
/// Whether `s` has one of CODE_WORDS, ASCII case-insensitively and without a copy.
pub(crate) fn says_code(s: &str) -> bool {
    let b = s.as_bytes();
    CODE_WORDS.iter().any(|w| b.windows(w.len()).any(|x| x.eq_ignore_ascii_case(w.as_bytes())))
}
/// Whether `s` speaks of a code or a password as a word: "Your code is 4417", "passcode", and not
/// "Bump image decoder".
fn names_code(s: &str) -> bool {
    says_code(s)
        && s.split(|c: char| !c.is_alphanumeric()).any(|w| {
            let w = w.to_lowercase();
            w == "otp" || w.ends_with("code") || w.ends_with("codes") || w.contains("password")
        })
}
/// The person's own addresses in a row's account.
fn own_of(c: &Card, owners: &Owners) -> Vec<String> {
    owners.get(&c.account).map(|o| o.iter().cloned().collect()).unwrap_or_default()
}
/// The impostor guard's verdict on a row, as the reader has it (read.rs), its stored text
/// included, so the list and the reader agree; a store error fails the list as any other read
/// does. Any row can carry a warning, so the sender alone is looked at first, and the message read
/// only for the few it says something about. A sign too weak to warn with (`Impostor::warns`) is
/// kept to the rows that could show a sign-in code, which it still keeps from being offered.
fn impostor_of(st: &Store, c: &Card, now_ms: i64, owners: &Owners) -> Result<Option<Impostor>, Fault> {
    let own = own_of(c, owners);
    let code = could_show_a_code(&c.subject, &c.preview, c.date, now_ms);
    if !code && !crate::impostor::worth_reading(st, &c.account, &c.sender, c.sender_address.as_deref(), &own) {
        return Ok(None);
    }
    Ok(crate::read::newest_impostor(st, &c.account, &c.id, &own)?.filter(|i| code || i.warns()))
}
fn could_show_a_code(subject: &str, preview: &str, date_ms: i64, now_ms: i64) -> bool {
    CODE_FRESH.contains(&now_ms.saturating_sub(date_ms))
        && (says_code(subject) || says_code(preview) || inbox_core::signin::intent(subject, preview) || inbox_core::login_code::may_hold(subject, preview))
}
/// `impostor_of` for one message that just came, whatever its conversation's newest is: whether nothing of a
/// sign-in in it may be offered.
pub(crate) fn guard_holds(st: &Store, a: &str, m: inbox_store::projection::NewestMessage, subject: &str, date_ms: i64, now_ms: i64, own: &[String]) -> bool {
    let code = could_show_a_code(subject, &m.preview, date_ms, now_ms);
    (code || crate::impostor::worth_reading(st, a, &m.from.name, m.from.address.as_deref(), own)) && crate::read::impostor_in(st, a, m, own).is_some_and(|i| code || i.warns())
}
/// The age range a row's newest message is read for a sign-in in: up to the longest a sign-in
/// counts (an hour), and a few minutes ahead (a sender's clock).
const SIGNIN_FRESH: Range<i64> = -inbox_core::signin::AHEAD_MS..inbox_core::signin::LONGEST_MS;
/// Whether a message is read for a code or a sign-in: it just came, and its subject or preview speaks of
/// one. The row and the notification ask the same.
pub(crate) fn may_hold_a_code(subject: &str, preview: &str, date_ms: i64, now_ms: i64) -> bool {
    SIGNIN_FRESH.contains(&(now_ms - date_ms))
        && (says_code(subject) || says_code(preview) || inbox_core::signin::intent(subject, preview) || inbox_core::login_code::may_hold(subject, preview))
}
/// Whether a row is read for a sign-in at all: for its own code and link, or for a card's code.
fn may_sign_in(c: &Card, now_ms: i64) -> bool {
    may_hold_a_code(&c.subject, &c.preview, c.date, now_ms)
}
/// What a row's newest message holds of a sign-in beyond the row's own words (its link, when it
/// stops working, its codes): read only while it's fresh and its subject or preview says sign in or
/// speaks of a code, and never for mail the impostor guard flags. None for every other row.
///
/// A code found here takes no sign of an impostor at all, the weak ones too: `impostor_of` drops those
/// on a row whose own words don't say "code", and a look-alike domain can prove itself.
fn signin_of(st: &Store, c: &Card, now_ms: i64, flagged: bool, owners: &Owners) -> Result<Option<SignInFacts>, Fault> {
    if flagged || !may_sign_in(c, now_ms) {
        return Ok(None);
    }
    let Some(mut facts) = crate::read::newest_signin(st, &c.account, &c.id, &c.subject, &inbox_store::text::preview(&c.preview, 300), c.date)? else { return Ok(None) };
    if facts.held_back {
        return Ok(Some(facts));
    }
    if facts.code.is_some() || facts.code_to_copy.is_some() {
        let guard = || crate::read::newest_impostor(st, &c.account, &c.id, &own_of(c, owners));
        match inbox_core::caught::once(|| ("code", &c.account, &c.id, c.date, crate::read::seen_newest(st, &c.account, &c.id)), guard) {
            None => return Ok(Some(SignInFacts { held_back: true, ..SignInFacts::default() })),
            Some(said) => if said?.is_some() {
                (facts.code, facts.code_to_copy) = (None, None);
            },
        }
    }
    // "Your code is 4417", or "valid for 10 minutes" from a shop, in a mail that doesn't speak of signing
    // in: its code or nothing.
    if !inbox_core::signin::intent(&c.subject, &c.preview) {
        if facts.code.is_none() && facts.code_to_copy.is_none() {
            return Ok(None);
        }
        facts = SignInFacts { expires: facts.expires.filter(|_| facts.code.is_some()), code: facts.code, code_to_copy: facts.code_to_copy, ..SignInFacts::default() };
    }
    Ok((facts != SignInFacts::default()).then_some(facts))
}
fn summary(st: &Store, c: Card, now_ms: i64, fresh: bool, a: p::Addresses, owners: &Owners) -> Result<Summary, Fault> {
    summary_in(st, c, now_ms, fresh, a, owners, false)
}
/// A row. In Sent and Drafts (`sent`) it names who the mail went to and never reads as unread.
fn summary_in(st: &Store, mut c: Card, now_ms: i64, fresh: bool, a: p::Addresses, owners: &Owners, sent: bool) -> Result<Summary, Fault> {
    use inbox_store::text;
    let own = owners.get(&c.account);
    let mine = |p: &p::Person| {
        !text::relayed(&p.name)
            && p.address
                .as_deref()
                .is_some_and(|x| own.is_some_and(|o| o.contains(&x.trim().to_lowercase())))
    };
    let person = |p: &p::Person, sender: bool| Participant {
        name: text::best_name(&p.name, p.address.as_deref()),
        address: p.address.clone(),
        me: mine(p),
        sender,
    };
    let all_mine = !a.from.is_empty() && a.from.iter().all(mine);
    let sent_to: Vec<Participant> = a.sent_to.iter().map(|p| person(p, false)).filter(|p| !p.me).collect();
    if sent {
        c.unread = false;
        c.unread_count = 0;
    }
    // Filed in Sent but addressed only to the person (a note to self, a group's copy).
    let to_self = sent && sent_to.is_empty() && !a.sent_to.is_empty();
    let mut people: Vec<Participant> = if to_self {
        a.sent_to.iter().take(1).map(|p| person(p, false)).collect()
    } else if sent && !sent_to.is_empty() {
        let mut v: Vec<Participant> = vec![];
        for p in sent_to {
            if !v.iter().any(|x| x.address.is_some() && x.address == p.address) {
                v.push(p);
            }
        }
        v
    } else if all_mine {
        let mut v: Vec<Participant> = vec![];
        for p in a.to.iter().map(|p| person(p, false)).filter(|p| !p.me) {
            if !v.iter().any(|x| x.address.is_some() && x.address == p.address) {
                v.push(p);
            }
        }
        if v.is_empty() {
            // A note to self, or recipients not known: the person.
            v = a.from.iter().take(1).map(|p| person(p, true)).collect();
        }
        v
    } else {
        a.from.iter().map(|p| person(p, true)).collect()
    };
    // Everyone but the person among the senders and the newest message's To and Cc: Reply all
    // reaches someone Reply doesn't when that's more than one.
    let mut others: Vec<String> = a.from.iter().chain(&a.to).filter(|p| !mine(p)).filter_map(|p| p.address.as_deref()).map(|x| x.trim().to_lowercase()).filter(|x| !x.is_empty()).collect();
    others.sort();
    others.dedup();
    let reply_all = others.len() > 1;
    people.truncate(8);
    let lead = people
        .iter()
        .find(|p| !p.me)
        .map(|p| p.name.clone())
        .or_else(|| a.first_to.as_ref().map(|p| text::best_name(&p.name, p.address.as_deref())))
        .unwrap_or_default();
    let several = people.len() > 1;
    let participants = people
        .iter()
        .map(|p| {
            if p.me {
                "me"
            } else if several {
                first_name(&p.name)
            } else {
                p.name.as_str()
            }
        })
        .collect::<Vec<_>>()
        .join(", ");
    c.sender = text::best_name(&c.sender, c.sender_address.as_deref());
    c.preview = text::preview(&c.preview, 300);
    // Where the guard can't read it, it warns of nothing, and nothing of a sign-in is offered.
    let guard = inbox_core::caught::once(|| ("guard", &c.account, &c.id, &c.subject, &c.preview, c.date, crate::read::seen_newest(st, &c.account, &c.id)), || impostor_of(st, &c, now_ms, owners));
    let unread = guard.is_none() && inbox_core::caught::caught(|| may_sign_in(&c, now_ms)).unwrap_or(true);
    let impostor = guard.unwrap_or(Ok(None))?;
    let mut triage = a.triage;
    let borrowed = triage.as_mut().and_then(|t| crate::impostor::pay_on_row(st, &c.account, &c.id, &mut t.row_actions));
    if let Some(t) = triage.as_mut() {
        crate::impostor::rsvp_on_row(st, &c.account, &c.id, &mut t.row_actions, now_ms, false);
    }
    let warning = impostor.as_ref().and_then(|i| i.warning(&lead)).or(borrowed);
    let held_back = || Ok(Some(SignInFacts { held_back: true, ..SignInFacts::default() }));
    let read = || signin_of(st, &c, now_ms, impostor.is_some(), owners);
    let signin = if unread { held_back() } else { inbox_core::caught::once(|| ("sign-in", &c.account, &c.id, &c.subject, &c.preview, c.date), read).unwrap_or_else(held_back) }?;
    let pinned = st.is_pinned(&c.account, &c.id)?;
    let watched = st.is_watched(&c.account, &c.id)?;
    Ok(Summary {
        key: Key::new(&c.account, &c.id),
        facts: c,
        fresh,
        lead,
        participants,
        people,
        mailboxes: a.boxes,
        impostor,
        warning,
        signin,
        pinned,
        watched,
        reply_all,
        triage,
    })
}
#[allow(clippy::large_enum_variant, reason = "short-lived values of a list page, built and consumed once")]
enum Segment {
    One(Row),
    Many {
        preview: Option<Vec<(Card, bool)>>,
        filter: Option<Vec<Facet>>,
        span: Option<(i64, i64)>,
        n: usize,
        member: Option<&'static str>,
    },
    /// One conversation of a folded list, by its key: `member` where it shows under its sender's
    /// open row, and whether it's the last there.
    Key {
        key: Key,
        date: i64,
        member: Option<bool>,
    },
}
impl Segment {
    fn len(&self) -> usize {
        match self {
            Self::One(_) | Self::Key { .. } => 1,
            Self::Many { n, .. } => *n,
        }
    }
}
fn many(
    f: Option<Vec<Facet>>,
    span: Option<(i64, i64)>,
    n: usize,
    member: Option<&'static str>,
) -> Segment {
    Segment::Many {
        preview: None,
        filter: f,
        span,
        n,
        member,
    }
}
fn heading(label: &str, count: usize) -> Segment {
    Segment::One(Row::Heading {
        key: format!("h:{label}"),
        label: label.into(),
        count,
    })
}
/// A day bucket's heading, keyed by the bucket's newest day rather than its words, so the
/// same row carries on when midnight renames it ("Today" becomes "Yesterday") and the list
/// keeps its place.
fn day_heading(b: &Bucket, count: usize) -> Segment {
    Segment::One(Row::Heading {
        key: format!("h:{}", b.to),
        label: b.label.clone(),
        count,
    })
}
struct Bucket {
    label: String,
    from: i64,
    to: i64,
    n: usize,
}
/// The day headings over the tally's days, exact on every day. The tally counts by days that
/// start at midnight by one offset (the zone's when the engine started, or last re-tallied);
/// on the other side of a daylight-saving change a true local midnight is an hour from that.
/// So each tally day is split at the true midnights it holds, and where the sliver beyond one
/// falls under another heading, its conversations are counted (a window of at most an hour,
/// and only at a heading's edge) and moved there; heading ranges are true midnights, so the
/// rows each heading fetches are the ones it counts.
fn buckets(
    st: &Store,
    sc: p::ListScope<'_>,
    f: Option<&[Facet]>,
    clock: &LocalClock,
    days: &BTreeMap<i64, Count>,
) -> Result<Vec<Bucket>, Fault> {
    let truth = |fixed: i64| clock.start_of_day(fixed + DAY_MS / 2);
    let count = |lo: i64, hi: i64| -> Result<usize, Fault> {
        Ok(if lo < hi { st.segment_newer(sc, f, Some((lo, hi)), lo, false)? } else { 0 })
    };
    // Pieces newest first: (label, from, to, n).
    let mut pieces: Vec<(String, i64, i64, usize)> = vec![];
    let mut prev: Option<(i64, i64)> = None;
    for (&d, c) in days.iter().rev() {
        let hi = match prev {
            Some((pd, plo)) if pd == d + DAY_MS => plo,
            _ => truth(d + DAY_MS),
        };
        let lo = truth(d);
        prev = Some((d, lo));
        let label = date_heading(clock, d + DAY_MS / 2);
        let mut n = c.total;
        let mut top = None;
        let mut bottom = None;
        // The end of this tally day lies on the next date.
        if hi < d + DAY_MS && n > 0 {
            let next = date_heading(clock, hi);
            if next != label {
                let k = count(hi, d + DAY_MS)?.min(n);
                n -= k;
                top = Some((next, hi, d + DAY_MS, k));
            }
        }
        // Its start lies on the date before.
        if lo > d && n > 0 {
            let before = date_heading(clock, lo - 1);
            if before != label {
                let k = count(d, lo)?.min(n);
                n -= k;
                bottom = Some((before, d, lo, k));
            }
        }
        let main_hi = if top.is_some() { hi } else { hi.max(d + DAY_MS) };
        let main_lo = if bottom.is_some() { lo } else { lo.min(d) };
        pieces.extend(top.filter(|p| p.3 > 0));
        // A day whose conversations all belong to its neighbours has no heading of its own;
        // a day with none (a stack's, in the Shelf list) keeps its range.
        if n > 0 || c.total == 0 {
            pieces.push((label, main_lo, main_hi, n));
        }
        pieces.extend(bottom.filter(|p| p.3 > 0));
    }
    let mut out: Vec<Bucket> = vec![];
    for (label, from, to, n) in pieces {
        if let Some(b) = out.last_mut()
            && b.label == label
        {
            b.from = b.from.min(from);
            b.to = b.to.max(to);
            b.n += n;
        } else {
            out.push(Bucket { label, from, to, n });
        }
    }
    Ok(out)
}
/// The tally's day that `t` falls in, by the offset the tally's day keys were made with.
fn tally_day(days: &BTreeMap<i64, Count>, clock: &LocalClock, t: i64) -> i64 {
    let offset = days.keys().next().map_or(i64::from(clock.offset_s) * 1000, |k| (-k).rem_euclid(DAY_MS));
    t - (t + offset).rem_euclid(DAY_MS)
}
/// The lists that fold by sender where the query asks: what doesn't need the person. Needs you,
/// New people, Waiting on and Receipts & Records never do.
fn folds(tab: Option<&str>, scope: &str) -> bool {
    match tab {
        Some(t) => t == inbox_core::views::HOME_UPDATES,
        None => matches!(scope, inbox_core::views::BUCKET_NEWSLETTERS | inbox_core::views::BUCKET_EVERYTHING_ELSE),
    }
}
/// A list by day with one row a sender (`inbox_store::fold`): each sender's row stands under the
/// day of its newest conversation, the rest under it where it's open. A sign-in or a code that
/// could still be used is never put behind a row, nor is a sender the impostor guard finds odd:
/// its rows may carry a warning, which the sender's row would hide.
fn folded(st: &Store, sc: p::ListScope<'_>, f: Option<&[Facet]>, clock: &LocalClock, owners: &Owners, fold: &Fold, seg: &mut Vec<Segment>) -> Result<(), Fault> {
    let mut slots = st.fold_slots(sc, f)?;
    // (A tab of Home's: what Everything Else says is due is what somebody sells.)
    let ahead = crate::ahead::ahead(st, &slots, |_| f.is_some(), clock)?;
    for s in &mut slots {
        s.ahead = ahead.get(&s.key).copied();
        // (One that can't be read may be one: it isn't put behind its sender's row.)
        let signs_in = || names_code(&s.subject) || names_code(&s.preview) || inbox_core::signin::intent(&s.subject, &s.preview);
        s.alone |= CODE_FRESH.contains(&(clock.now_ms - s.date)) && inbox_core::caught::once(|| ("alone", &s.key.0, &s.key.1, &s.subject, &s.preview), signs_in).unwrap_or(true);
    }
    // Asked once a sender, and only of those whose company (or mail service) is there twice.
    let company = |address: &str| {
        let host = address.rsplit_once('@').map_or("", |v| v.1);
        inbox_domain::registrable(host).unwrap_or_else(|| host.to_owned())
    };
    let mut from: std::collections::HashMap<String, usize> = Default::default();
    for s in &slots {
        *from.entry(company(&s.address)).or_default() += 1;
    }
    let mut odd: std::collections::HashMap<(String, String, String), bool> = Default::default();
    for s in slots.iter_mut().filter(|s| !s.alone) {
        if from.get(&company(&s.address)).is_some_and(|n| *n > 1) {
            s.alone = *odd.entry((s.key.0.clone(), s.address.clone(), s.name.clone())).or_insert_with(|| {
                let own: Vec<String> = owners.get(&s.key.0).map(|o| o.iter().cloned().collect()).unwrap_or_default();
                let odd = || {
                    crate::break_on_purpose("odd", &s.name);
                    crate::impostor::worth_reading(st, &s.key.0, &s.name, Some(&s.address), &own)
                };
                inbox_core::caught::once(|| ("odd", &s.key.0, &s.name, &s.address), odd).unwrap_or(true)
            });
        }
    }
    let dates: std::collections::HashMap<Key, i64> = if fold.open.is_empty() { Default::default() } else { slots.iter().map(|s| (Key::new(&s.key.0, &s.key.1), s.date)).collect() };
    let mut under: Option<(String, usize)> = None;
    for e in inbox_store::fold::fold(slots, &st.own_domains()?, &fold.never, &fold.open) {
        let label = date_heading(clock, e.date());
        let at = match &under {
            Some((l, at)) if *l == label => *at,
            _ => {
                // Keyed by the end of its newest day, as `day_heading` is: midnight renames it in place.
                let to = clock.day_start(e.date(), 1);
                seg.push(Segment::One(Row::Heading { key: format!("h:{to}"), label: label.clone(), count: 0 }));
                under = Some((label, seg.len() - 1));
                seg.len() - 1
            }
        };
        if let Segment::One(Row::Heading { count, .. }) = &mut seg[at] {
            *count += e.conversations();
        }
        match e {
            inbox_store::fold::Entry::Thread { key, date } => seg.push(Segment::Key { key, date, member: None }),
            inbox_store::fold::Entry::Sender(s) => {
                let shown: Vec<Key> = if s.open { s.keys() } else { vec![] };
                seg.push(Segment::One(Row::Sender(s)));
                let n = shown.len();
                seg.extend(shown.into_iter().enumerate().map(|(i, key)| Segment::Key { date: dates.get(&key).copied().unwrap_or_default(), key, member: Some(i + 1 == n) }));
            }
        }
    }
    Ok(())
}
fn stack(st: &Store, sc: p::ListScope<'_>, g: &Group, demo: bool) -> Result<Stack, Fault> {
    let kind = &g.facets.first().ok_or(Fault::Invalid)?.kind;
    let top = st.top_cards(sc, kind, 6)?;
    let newest = top.first().ok_or(Fault::Stale)?.date;
    let mut senders = vec![];
    for c in &top {
        let name = inbox_store::text::best_name(&c.sender, c.sender_address.as_deref());
        if !senders.contains(&name) {
            senders.push(name);
        }
    }
    if senders.len() < 6 && top.len() < g.count.total {
        senders = st.stack_senders(sc, kind)?.iter().map(|n| inbox_store::text::best_name(n, None)).collect();
        senders.dedup();
    }
    Ok(Stack {
        id: g.spec.id,
        name: g.spec.name,
        count: g.count.clone(),
        senders,
        newest,
        archivable: demo,
    })
}
pub(crate) fn view(
    st: &Store,
    q: &ViewQuery,
    clock: LocalClock,
    revision: u64,
    ignore_fresh: bool,
) -> Result<ListPage, Fault> {
    view_page(st, q, clock, revision, false, ignore_fresh)
}

fn view_page(st: &Store, q: &ViewQuery, clock: LocalClock, revision: u64, flat_split: bool, ignore_fresh: bool) -> Result<ListPage, Fault> {
    if q.at_revision.is_some_and(|v| v != revision) {
        return Err(Fault::Stale);
    }
    // "date:<ms>": land on the first conversation older than the end of that local day.
    // "offset:<n>": land near ordinal n at the current revision (clamped to the last page if
    // background writes shrank the list), so scrolled refreshes finish in one round-trip.
    let by_date = q.after.as_deref().and_then(|k| k.strip_prefix("date:")).map(|v| v.parse::<i64>().map_err(|_| Fault::Invalid)).transpose()?;
    let by_offset = q.after.as_deref().and_then(|k| k.strip_prefix("offset:")).map(|v| v.parse::<usize>().map_err(|_| Fault::Invalid)).transpose()?;
    let mut start = if by_date.is_some() {
        0
    } else if let Some(n) = by_offset {
        n
    } else if let Some(k) = &q.after {
        let mut it = k.split(':');
        if it.next() != Some("page")
            || it.next().and_then(|v| v.parse::<u64>().ok()) != Some(revision)
            || it.next().and_then(|v| v.parse::<u64>().ok()) != Some(q.epoch)
        {
            return Err(Fault::Stale);
        }
        it.next()
            .ok_or(Fault::Invalid)?
            .parse::<usize>()
            .map_err(|_| Fault::Invalid)?
    } else {
        0
    };
    let account = home_account(st, q.preset, scope(q), q.route.all)?;
    let mut sc = slots(st, q.preset, scope(q), q.route.all, account.as_deref(), clock.now_ms)?;
    // What the list is called by: an account's inbox keeps its own name over Home's rows.
    let named = if account.is_some() { scope(q) } else { sc.id };
    sc.ignore_fresh = ignore_fresh;
    let g = groups(st, q, sc)?;
    // Avoid full catalog() tally + 30-day inbox count aggregation on every View page:
    // view_page only needs shown_accounts() and (for non-unified MailScope::Mailbox) one collection row.
    let accounts = st.shown_accounts()?;
    let demo = accounts.iter().all(|a| a.kind == "synthetic");
    let owners = owners(st, &accounts)?;
    // Unified role scopes, and Aplos's sidebar buckets (one list each, across every account).
    let unified = p::UNIFIED
        .iter()
        .find(|(id, _, _)| *id == named)
        .map(|(_, name, _)| *name)
        .or_else(|| crate::api::SidebarBucket::from_scope(named).filter(|b| *b != crate::api::SidebarBucket::Home).map(crate::api::SidebarBucket::label));
    let mailbox = if unified.is_some() {
        None
    } else {
        st.scope_box(named)?
    };
    let sent_scope = matches!(named, "@sent" | "@drafts")
        || mailbox.as_ref().is_some_and(|(_, _, role)| matches!(role.as_str(), "sent" | "drafts"));
    let scope_title = match &q.route.scope {
        MailScope::Inboxes => "All inboxes".into(),
        MailScope::Starred => "Starred".into(),
        MailScope::Mailbox(_) if unified.is_some() => unified.unwrap_or_default().to_owned(),
        MailScope::Mailbox(_) => {
            let (account, name, role) = mailbox.as_ref().ok_or(Fault::Invalid)?;
            if role == "inbox" {
                format!(
                    "{} inbox",
                    accounts
                        .iter()
                        .find(|a| a.id == *account)
                        .ok_or(Fault::Invalid)?
                        .name
                )
            } else {
                name.clone()
            }
        }
    };
    let sections = g
        .groups
        .iter()
        .map(|x| Section {
            id: x.spec.id,
            name: x.spec.name,
            count: x.count.clone(),
        })
        .collect();
    let mut tabs = vec![];
    let mut active_tab = None;
    let mut title = scope_title.clone();
    let mut count = g.total.clone();
    let mut seg = vec![];
    // Sections, splits and bundles sort an inbox. Every other mailbox, and an inbox whose
    // bundles are switched off (`route.all`), is one plain list, newest first, by day.
    let inbox = sc.id == p::INBOXES || sc.id == crate::api::HOME_SCOPE || mailbox.as_ref().is_some_and(|(_, _, role)| role == "inbox");
    let plain = !inbox || q.route.all;
    let by_day = q.preset.spec().group_by == GroupBy::Date;
    let prepend_pinned = |sc: &mut p::ListScope<'_>, seg: &mut Vec<Segment>, f: Option<&[Facet]>| -> Result<bool, Fault> {
        if !inbox || flat_split || q.unread_only {
            return Ok(false);
        }
        let pinned = st.pinned_in_scope(*sc, f, false)?;
        if pinned.is_empty() {
            return Ok(false);
        }
        sc.exclude_pinned = true;
        seg.push(heading("Pinned", pinned.len()));
        let n = pinned.len();
        seg.push(Segment::Many {
            preview: Some(pinned),
            filter: None,
            span: None,
            n,
            member: None,
        });
        Ok(true)
    };
    let dated = |sc: p::ListScope<'_>, days: &BTreeMap<i64, Count>, seg: &mut Vec<Segment>| {
        for b in buckets(st, sc, None, &clock, days)? {
            seg.push(day_heading(&b, b.n));
            seg.push(many(None, Some((b.from, b.to)), b.n, None));
        }
        Ok::<(), Fault>(())
    };
    match q.preset.spec().presentation {
        _ if q.unread_only && !flat_split => {
            // Use the current scope tally, not section freshness (which can remain pinned
            // while the user reads). The corresponding segment filters x.u before LIMIT.
            let matches = if sent_scope { 0 } else { count.unread };
            seg.push(many(None, None, matches, None));
        }
        Presentation::Tabs => {
            if inbox && !q.route.all {
                for x in &g.groups {
                    tabs.push(Tab {
                        id: x.spec.id,
                        name: x.spec.name,
                        unread: x.count.unread,
                    });
                }
                // The tab asked for; where none was and the tabs are by day (the inbox's
                // splits), the first that holds anything.
                let tab_idx = g
                    .groups
                    .iter()
                    .position(|x| q.route.tab.is_some_and(|t| x.spec.id == t || crate::api::split_section_id(t) == Some(x.spec.id)))
                    .or_else(|| g.groups.iter().position(|x| by_day && x.count.total > 0))
                    .unwrap_or(0);
                let x = &g.groups[tab_idx];
                active_tab = Some(x.spec.id);
                count = x.count.clone();
                let f = filter(&x.facets, &g.all);
                if flat_split {
                    seg.push(many(f, None, if q.unread_only { count.unread } else { count.total }, None));
                } else {
                    let has_pinned = prepend_pinned(&mut sc, &mut seg, f.as_deref())?;
                    let body_groups = if has_pinned { Some(groups(st, q, sc)?) } else { None };
                    let bx = body_groups.as_ref().map_or(x, |bg| &bg.groups[tab_idx]);
                    if let Some(fold) = q.fold.as_ref().filter(|_| by_day && folds(active_tab, sc.id)) {
                        folded(st, sc, f.as_deref(), &clock, &owners, fold, &mut seg)?;
                    } else if by_day {
                        for b in buckets(st, sc, f.as_deref(), &clock, &bx.days)? {
                            seg.push(day_heading(&b, b.n));
                            seg.push(many(f.clone(), Some((b.from, b.to)), b.n, None));
                        }
                    } else if bx.count.total > 0 {
                        seg.push(many(f, None, bx.count.total, None));
                    }
                }
            } else if by_day {
                let has_pinned = prepend_pinned(&mut sc, &mut seg, None)?;
                let body_groups = if has_pinned { Some(groups(st, q, sc)?) } else { None };
                let days = body_groups.as_ref().map_or(&g.days, |bg| &bg.days);
                dated(sc, days, &mut seg)?;
            } else {
                let has_pinned = prepend_pinned(&mut sc, &mut seg, None)?;
                let total = if has_pinned {
                    groups(st, q, sc)?.total.total
                } else {
                    g.total.total
                };
                if total > 0 {
                    seg.push(many(None, None, total, None));
                }
            }
        }
        Presentation::Stacked => {
            let chosen_idx = q
                .route
                .stack
                .and_then(|id| g.groups.iter().position(|x| x.spec.id == id));
            if chosen_idx.is_some() || plain {
                let f = if let Some(idx) = chosen_idx {
                    let x = &g.groups[idx];
                    count = x.count.clone();
                    title = x.spec.name.into();
                    filter(&x.facets, &g.all)
                } else {
                    if q.route.all && inbox {
                        title = "All".into();
                    }
                    None
                };
                let has_pinned = prepend_pinned(&mut sc, &mut seg, f.as_deref())?;
                let body_groups = if has_pinned { Some(groups(st, q, sc)?) } else { None };
                let days = match (chosen_idx, body_groups.as_ref()) {
                    (Some(idx), Some(bg)) => &bg.groups[idx].days,
                    (Some(idx), None) => &g.groups[idx].days,
                    (None, Some(bg)) => &bg.days,
                    (None, None) => &g.days,
                };
                if let Some(fold) = q.fold.as_ref().filter(|_| chosen_idx.is_none() && folds(None, sc.id)) {
                    folded(st, sc, None, &clock, &owners, fold, &mut seg)?;
                } else {
                    for b in buckets(st, sc, f.as_deref(), &clock, days)? {
                        seg.push(day_heading(&b, b.n));
                        seg.push(many(f.clone(), Some((b.from, b.to)), b.n, None));
                    }
                }
            } else {
                if sc.id == p::INBOXES {
                    title = "Inbox".into();
                }
                let mut last = None;
                for x in &g.groups {
                    if x.count.total == 0 {
                        continue;
                    }
                    let label = x.spec.heading.unwrap_or(x.spec.name);
                    if last.is_none_or(|(_, l)| l != label) {
                        last = Some((seg.len(), label));
                        seg.push(heading(label, 0));
                    }
                    if let Some((i, _)) = last
                        && let Segment::One(Row::Heading { count, .. }) = &mut seg[i]
                    {
                        *count += if x.spec.kind == SectionKind::Stack {
                            1
                        } else {
                            x.count.total
                        };
                    }
                    if x.spec.kind == SectionKind::Stack {
                        seg.push(Segment::One(Row::Stack(stack(st, sc, x, demo)?)));
                    } else {
                        let f = filter(&x.facets, &g.all);
                        if q.preset == PresetId::Column
                            && !q.route.more
                            && x.count.total > PREVIEW + 1
                        {
                            let preview = st.segment(sc, f.as_deref(), None, 0, PREVIEW, false)?;
                            let visible = preview.iter().filter(|(c, _)| c.unread).count();
                            seg.push(Segment::Many {
                                filter: f,
                                span: None,
                                n: PREVIEW,
                                member: None,
                                preview: Some(preview),
                            });
                            seg.push(Segment::One(Row::More {
                                section: x.spec.id,
                                hidden: Count {
                                    total: x.count.total - PREVIEW,
                                    unread: x.count.unread - visible,
                                },
                            }));
                        } else {
                            seg.push(many(f, None, x.count.total, None));
                        }
                    }
                }
            }
        }
        Presentation::Shelf if plain => {
            let has_pinned = prepend_pinned(&mut sc, &mut seg, None)?;
            let body_groups = if has_pinned { Some(groups(st, q, sc)?) } else { None };
            let days = body_groups.as_ref().map_or(&g.days, |bg| &bg.days);
            dated(sc, days, &mut seg)?;
        }
        Presentation::Shelf => {
            let mut days = BTreeMap::new();
            let mut people = BTreeSet::new();
            let mut stacks = vec![];
            for x in &g.groups {
                if x.spec.kind == SectionKind::Rows {
                    people.extend(x.facets.iter().cloned());
                    for (&d, c) in &x.days {
                        add(days.entry(d).or_default(), c);
                    }
                } else if x.count.total > 0 {
                    let b = stack(st, sc, x, demo)?;
                    days.entry(tally_day(&g.days, &clock, b.newest)).or_default();
                    stacks.push((b, filter(&x.facets, &g.all)));
                }
            }
            stacks.sort_by_key(|(s, _)| std::cmp::Reverse(s.newest));
            let people_f = filter(&people, &g.all);
            for d in buckets(st, sc, people_f.as_deref(), &clock, &days)? {
                let these = stacks
                    .iter()
                    .filter(|(s, _)| s.newest >= d.from && s.newest < d.to);
                seg.push(day_heading(&d, d.n + these.clone().count()));
                seg.push(many(
                    filter(&people, &g.all),
                    Some((d.from, d.to)),
                    d.n,
                    None,
                ));
                for (s, f) in these {
                    seg.push(Segment::One(Row::Stack(s.clone())));
                    if q.route.open.contains(&s.id) {
                        seg.push(many(f.clone(), None, s.count.total, Some(s.id)));
                    }
                }
            }
        }
        Presentation::Single => return Err(Fault::Invalid),
    }
    let rows_total: usize = seg.iter().map(Segment::len).sum();
    if let Some(day) = by_date {
        let cutoff = day + 86_400_000;
        let (mut at, mut found) = (0usize, None);
        // The first row, in the page's own order, dated at or before the end of that day: a run
        // of conversations by its count, a single row (a bundle, by its newest mail; a
        // conversation; a member) by its date. Sectioned layouts land in the first section
        // that reaches back to the day.
        for (i, s) in seg.iter().enumerate() {
            let hit = match s {
                Segment::Many { filter, span, n, .. } => {
                    let k = st.segment_newer(sc, filter.as_deref(), *span, cutoff, q.unread_only)?.min(*n);
                    (k < *n).then_some(k)
                }
                // A bundle or a section's More row holds the day when any of its conversations is
                // dated at or before it: land on that row (the person opens it there).
                Segment::One(Row::Stack(b)) => {
                    // Date-ordered layouts place a bundle under the day of its newest mail: that
                    // alone places it. A sectioned one (Column) gathers older mail in it.
                    let reaches = b.newest < cutoff
                        || q.preset == PresetId::Column && g.groups.iter().find(|x| x.spec.id == b.id).is_some_and(|x| {
                            let f = filter(&x.facets, &g.all);
                            st.segment_newer(sc, f.as_deref(), None, cutoff, false).is_ok_and(|k| k < b.count.total)
                        });
                    reaches.then_some(0)
                }
                Segment::One(Row::More { .. }) => match i.checked_sub(1).map(|p| &seg[p]) {
                    Some(Segment::Many { filter: f, .. }) => {
                        let total = st.segment_newer(sc, f.as_deref(), None, i64::MIN, false).unwrap_or(0);
                        let newer = st.segment_newer(sc, f.as_deref(), None, cutoff, false)?;
                        (newer < total).then_some(0)
                    }
                    _ => None,
                },
                Segment::One(Row::Thread(r) | Row::Member { row: r, .. }) => (r.facts.date < cutoff).then_some(0),
                Segment::One(Row::Sender(s)) => (s.newest < cutoff).then_some(0),
                // Under an open sender's row its older mail is there out of the list's order.
                Segment::Key { date, member, .. } => (member.is_none() && *date < cutoff).then_some(0),
                Segment::One(_) => None,
            };
            if let Some(k) = hit {
                // The day's heading, when this is the first row under it.
                found = Some(if k == 0 && i > 0 && matches!(seg[i - 1], Segment::One(Row::Heading { .. })) { at - 1 } else { at + k });
                break;
            }
            at += s.len();
        }
        start = found.unwrap_or(rows_total.saturating_sub(1));
    }
    let max_limit = if named == inbox_core::views::BUCKET_RECORDS { 2000 } else { 200 };
    let page_limit = q.limit.clamp(1, max_limit);
    if by_offset.is_some() && start >= rows_total {
        start = rows_total.saturating_sub(page_limit);
    }
    if start > rows_total {
        return Err(Fault::Stale);
    }
    let end = start.saturating_add(page_limit).min(rows_total);
    // Conversations above rows[0] (runs, single conversations and bundle members; not
    // headings, bundles or More rows): "3 of 401" survives a reload further down.
    let mut first_conversation = 0;
    {
        let mut at = 0;
        for s in &seg {
            if at >= start {
                break;
            }
            let above = (start - at).min(s.len());
            match s {
                Segment::Many { .. } | Segment::Key { .. } | Segment::One(Row::Thread(_) | Row::Member { .. }) => first_conversation += above,
                // A closed sender's row stands for all of its conversations.
                Segment::One(Row::Sender(f)) if !f.open => first_conversation += f.count.total,
                Segment::One(_) => {}
            }
            at += s.len();
        }
    }
    // Collect visible segments first so contiguous day-bucketed runs share a single
    // st.segment() scan and the whole page makes a single batched st.page_addresses() call.
    enum Piece {
        One(Box<Row>),
        Cards {
            cards: Vec<(Card, bool)>,
            member: Option<&'static str>,
            skip: usize,
            total_n: usize,
        },
        Deferred {
            filter: Option<Vec<Facet>>,
            span: Option<(i64, i64)>,
            skip: usize,
            take: usize,
            member: Option<&'static str>,
            total_n: usize,
        },
    }
    let mut at = 0;
    let mut pieces: Vec<Piece> = vec![];
    // A folded list's visible conversations, read together and put in their places.
    let mut keyed: Vec<(usize, Key)> = vec![];
    for segment in seg {
        let n = segment.len();
        if at < end && at + n > start {
            match segment {
                Segment::One(r) => pieces.push(Piece::One(Box::new(r))),
                Segment::Key { key, member, .. } => {
                    keyed.push((pieces.len(), key));
                    pieces.push(Piece::Cards { cards: vec![], member: member.map(|_| FOLD_STACK), skip: 0, total_n: if member == Some(false) { 2 } else { 1 } });
                }
                Segment::Many {
                    filter,
                    span,
                    member,
                    preview,
                    ..
                } => {
                    let skip = start.saturating_sub(at);
                    let take = (end - at).min(n) - skip;
                    match preview {
                        Some(rows) => {
                            let cards: Vec<_> = rows.into_iter().skip(skip).take(take).collect();
                            if cards.len() != take {
                                return Err(Fault::Stale);
                            }
                            pieces.push(Piece::Cards { cards, member, skip, total_n: n });
                        }
                        None => pieces.push(Piece::Deferred {
                            filter,
                            span,
                            skip,
                            take,
                            member,
                            total_n: n,
                        }),
                    }
                }
            }
        }
        at += n;
    }
    if !keyed.is_empty() {
        let keys: Vec<Key> = keyed.iter().map(|(_, k)| k.clone()).collect();
        let mut found: std::collections::HashMap<Key, (Card, bool)> = st.segment_keys(sc, &keys)?.into_iter().map(|c| (Key::new(&c.0.account, &c.0.id), c)).collect();
        for (i, key) in keyed {
            let card = found.remove(&key).ok_or(Fault::Stale)?;
            if let Piece::Cards { cards, .. } = &mut pieces[i] {
                cards.push(card);
            }
        }
    }
    // Resolve deferred segments: merge runs of day-bucketed Many segments (separated only by
    // Row::Heading) that share the same filter and contiguous descending spans into one query.
    let mut i = 0;
    while i < pieces.len() {
        if let Piece::Deferred {
            filter,
            span: Some((first_lo, first_hi)),
            skip: first_skip,
            take: first_take,
            member: None,
            ..
        } = &pieces[i]
        {
            let filter_clone = filter.clone();
            let first_skip = *first_skip;
            let first_hi = *first_hi;
            let mut min_lo = *first_lo;
            let mut total_take = *first_take;
            let mut run = vec![(i, *first_take)];
            let mut j = i + 1;
            while j < pieces.len() {
                match &pieces[j] {
                    Piece::One(r) if matches!(**r, Row::Heading { .. }) => {
                        j += 1;
                    }
                    Piece::Deferred {
                        filter: f2,
                        span: Some((lo2, hi2)),
                        skip: 0,
                        take: t2,
                        member: None,
                        ..
                    } if *f2 == filter_clone && *hi2 <= min_lo => {
                        min_lo = *lo2;
                        total_take += *t2;
                        run.push((j, *t2));
                        j += 1;
                    }
                    _ => break,
                }
            }
            let cards = st.segment(
                sc,
                filter_clone.as_deref(),
                Some((min_lo, first_hi)),
                first_skip,
                total_take,
                q.unread_only,
            )?;
            if cards.len() != total_take {
                return Err(Fault::Stale);
            }
            let mut iter = cards.into_iter();
            for (idx, take) in run {
                let slice: Vec<_> = iter.by_ref().take(take).collect();
                if let Piece::Deferred { skip, total_n, .. } = pieces[idx] {
                    pieces[idx] = Piece::Cards { cards: slice, member: None, skip, total_n };
                }
            }
            i = j;
            continue;
        }
        if matches!(pieces[i], Piece::Deferred { .. })
            && let Piece::Deferred { filter, span, skip, take, member, total_n } = std::mem::replace(&mut pieces[i], Piece::One(Box::new(Row::Heading { key: String::new(), label: String::new(), count: 0 })))
        {
            let cards = st.segment(sc, filter.as_deref(), span, skip, take, q.unread_only)?;
            if cards.len() != take {
                return Err(Fault::Stale);
            }
            pieces[i] = Piece::Cards { cards, member, skip, total_n };
        }
        i += 1;
    }
    let all_cards: Vec<(Card, bool)> = pieces
        .iter()
        .flat_map(|p| match p {
            Piece::Cards { cards, .. } => cards.as_slice(),
            _ => &[],
        })
        .cloned()
        .collect();
    let mut addresses = st.page_addresses(&all_cards)?;
    let mut rows = vec![];
    for piece in pieces {
        match piece {
            Piece::One(r) => rows.push(*r),
            Piece::Cards { cards, member, skip, total_n } => {
                for (i, (c, fresh)) in cards.into_iter().enumerate() {
                    let addr = addresses
                        .remove(&(c.account.clone(), c.id.clone()))
                        .ok_or(Fault::Invalid)?;
                    let row = summary_in(st, c, clock.now_ms, fresh && !sent_scope, addr, &owners, sent_scope)?;
                    rows.push(if let Some(id) = member {
                        Row::Member {
                            row,
                            stack: id,
                            last: skip + i + 1 == total_n,
                        }
                    } else {
                        Row::Thread(row)
                    });
                }
            }
            Piece::Deferred { .. } => unreachable!(),
        }
    }
    if sent_scope {
        count.unread = 0;
    }
    Ok(ListPage {
        revision,
        epoch: q.epoch,
        clock,
        title,
        count,
        rows_total,
        rows,
        next: (end < rows_total).then(|| format!("page:{revision}:{}:{end}", q.epoch)),
        first_ordinal: start,
        first_conversation,
        sections,
        tabs,
        active_tab,
    })
}
pub(crate) fn targets(
    st: &Store,
    t: &Target,
    q: &ViewQuery,
    clock: LocalClock,
) -> Result<Vec<Key>, Fault> {
    match t {
        Target::Thread(k) => Ok(vec![k.clone()]),
        Target::Threads(keys) => Ok(keys.clone()),
        Target::Stack(id) => {
            let sc = st.list_scope(scope(q), clock.now_ms)?;
            let g = groups(st, q, sc)?;
            let x = g
                .groups
                .iter()
                .find(|x| x.spec.kind == SectionKind::Stack && x.spec.id == *id)
                .ok_or(Fault::Invalid)?;
            Ok(st
                .group_keys(
                    sc,
                    &x.facets
                        .iter()
                        .map(|f| f.kind.clone())
                        .collect::<BTreeSet<_>>(),
                )?
                .into_iter()
                .map(|(a, id)| Key::new(a, id))
                .collect())
        }
    }
}
/// Rows for conversation hits, in hit order, from whichever scope holds them (all mail, then
/// spam, then trash).
/// The rows for some conversations as one mailbox shows them (keys not in it are left out).
pub(crate) fn summaries(st: &Store, scope: &str, keys: &[Key]) -> Result<Vec<Summary>, Fault> {
    let owners = owners(st, &st.shown_accounts()?)?;
    let pairs: Vec<(String, String)> = keys.iter().take(500).map(|k| (k.account.clone(), k.id.clone())).collect();
    let cards: Vec<_> = st.cards_for(scope, &pairs)?.into_iter().map(|c| { let u = c.unread; (c, u) }).collect();
    let mut addr = st.page_addresses(&cards)?;
    let now = LocalClock::now().now_ms;
    cards
        .into_iter()
        .map(|(c, u)| {
            let a = addr.remove(&(c.account.clone(), c.id.clone())).ok_or(Fault::Invalid)?;
            summary(st, c, now, u, a, &owners)
        })
        .collect()
}
pub(crate) fn hit_rows(st: &Store, hits: &[inbox_store::search::Hit]) -> Result<Vec<Summary>, Fault> {
    let owners = owners(st, &st.shown_accounts()?)?;
    // All mail first, then what isn't there from spam, then from trash: a statement per scope.
    let mut found: std::collections::HashMap<(String, String), Card> = std::collections::HashMap::new();
    for scope in ["@live", "@junk", "@trash"] {
        let missing: Vec<(String, String)> = hits.iter().map(|h| (h.account.clone(), h.conversation.clone())).filter(|k| !found.contains_key(k)).collect();
        if missing.is_empty() {
            break;
        }
        for c in st.cards_for(scope, &missing)? {
            found.insert((c.account.clone(), c.id.clone()), c);
        }
    }
    let mut cards = vec![];
    for h in hits {
        if let Some(c) = found.remove(&(h.account.clone(), h.conversation.clone())) {
            let u = c.unread;
            cards.push((c, u));
        }
    }
    let mut addr = st.page_addresses(&cards)?;
    let now = LocalClock::now().now_ms;
    cards
        .into_iter()
        .map(|(c, u)| {
            let a = addr.remove(&(c.account.clone(), c.id.clone())).ok_or(Fault::Invalid)?;
            summary(st, c, now, u, a, &owners)
        })
        .collect()
}
pub(crate) fn search(st: &Store, cache: &mut inbox_store::intent::Cache, text: &str, clock: LocalClock) -> Result<Vec<Summary>, Fault> {
    if text.trim().is_empty() || text.len() > 1024 {
        return Err(Fault::Invalid);
    }
    let p = inbox_store::search::parse(text, clock.now_ms, i64::from(clock.offset_s) * 1000);
    cache.refresh(st, clock.now_ms)?;
    let page = st.search_page_with(&p, "@live", 0, 6, clock.now_ms, cache)?;
    hit_rows(st, &page.hits)
}
/// Who the words name, as the app shows them above the conversations: the plain words of a
/// search without from: or to: (those already say who), not the person's own name, not a split.
fn entities(st: &Store, cache: &inbox_store::intent::Cache, p: &inbox_store::search::Parsed, scope: &str, now_ms: i64) -> Result<Vec<EntityHit>, Fault> {
    let words: Vec<String> = p.terms.iter().map(|t| t.0.clone()).collect();
    if words.iter().all(|w| w.chars().filter(|c| c.is_alphanumeric()).count() < 2) || !p.filters.from.is_empty() || !p.filters.to.is_empty() || scope.starts_with(inbox_api::SPLIT_SCOPE) || st.names_the_person(p)? {
        return Ok(vec![]);
    }
    let typing = p.terms.last().is_some_and(|t| t.2);
    Ok(cache
        .lookup(&words, typing, 3, now_ms)
        .entities
        .into_iter()
        .map(|e| EntityHit {
            kind: match e.kind {
                inbox_store::intent::EntityKind::Person => EntityKind::Person,
                inbox_store::intent::EntityKind::Organisation => EntityKind::Organisation,
            },
            name: e.name,
            address: e.address,
            ranges: e.ranges,
            conversations: e.conversations,
            written: e.written > 0,
            last_ms: e.last_ms,
        })
        .collect())
}
/// A search's whole ordered result, taken at its first page, so later pages slice the same
/// order (the ranking moves with the clock and with background indexing).
pub(crate) struct Snapshot {
    id: u64,
    text: String,
    scope: String,
    revision: u64,
    hits: Vec<inbox_store::search::Hit>,
    capped: bool,
    rejected: Vec<Rejected>,
    ranked: bool,
    entities: Vec<EntityHit>,
}
#[derive(Default)]
pub(crate) struct Snapshots {
    next: u64,
    kept: std::collections::VecDeque<Snapshot>,
}
/// Aplos's unified sidebar search: the mail search over everything but spam and trash
/// (`@live`), then conversations only the triage index finds (AI summaries and facts), as rows
/// with no highlights. One page; no cursor (the sidebar asks again as the words change).
#[allow(clippy::too_many_arguments, reason = "the read pool's search state, as search_page")]
pub(crate) fn unified_search(
    st: &Store,
    snaps: &mut Snapshots,
    cache: &mut inbox_store::intent::Cache,
    query: &str,
    limit: usize,
    clock: LocalClock,
    revision: u64,
) -> Result<SearchPage, Fault> {
    let limit = limit.clamp(1, 200);
    let mut page = search_page(st, snaps, cache, query, "@live", limit, None, clock, revision)?;
    page.next = None;
    // Only for plain words: the triage index knows no from: or is:, and no word that was turned down.
    let p = inbox_store::search::parse(query, clock.now_ms, i64::from(clock.offset_s) * 1000);
    let plain = p.filters == inbox_store::search::Filters::default() && page.rejected.is_empty() && !p.order.iter().any(|o| o.2);
    if plain && page.hits.len() < limit {
        let have: BTreeSet<(String, String)> = page.hits.iter().map(|h| (h.row.key.account.clone(), h.row.key.id.clone())).collect();
        let extra: Vec<inbox_store::search::Hit> = st
            .triage_search_live(query, limit)?
            .into_iter()
            .filter(|(a, c, _)| !have.contains(&(a.clone(), c.clone())))
            .take(limit - page.hits.len())
            .map(|(account, conversation, _)| inbox_store::search::Hit { account, conversation })
            .collect();
        for row in hit_rows(st, &extra)? {
            page.hits.push(SearchHit { row, matches: Matches::default(), server: false });
            page.total += 1;
        }
    }
    Ok(page)
}
#[allow(clippy::too_many_arguments, reason = "one call site, each argument a distinct part of the page")]
pub(crate) fn search_page(
    st: &Store,
    snaps: &mut Snapshots,
    cache: &mut inbox_store::intent::Cache,
    text: &str,
    scope: &str,
    limit: usize,
    after: Option<&str>,
    clock: LocalClock,
    revision: u64,
) -> Result<SearchPage, Fault> {
    if text.trim().is_empty() || text.len() > 1024 {
        return Err(Fault::Invalid);
    }
    let limit = limit.clamp(1, 200);
    let p = inbox_store::search::parse(text, clock.now_ms, i64::from(clock.offset_s) * 1000);
    let (n, offset) = match after {
        None => {
            // The people index caught up first (nothing to do when no mail came in since).
            cache.refresh(st, clock.now_ms)?;
            let entities = entities(st, cache, &p, scope, clock.now_ms)?;
            // A split is an inbox tab of the person's own: newest first, as the inbox lists.
            let all = if scope.starts_with(inbox_api::SPLIT_SCOPE) { st.search_all(&p, scope, clock.now_ms)? } else { st.search_all_with(&p, scope, clock.now_ms, cache)? };
            snaps.next += 1;
            let rejected = p.rejected.iter().chain(&all.rejected).map(|(t, r)| Rejected { token: t.clone(), reason: r }).collect();
            snaps.kept.push_back(Snapshot { id: snaps.next, text: text.into(), scope: scope.into(), revision, hits: all.hits, capped: all.capped, rejected, ranked: all.ranked, entities });
            // A few searches stay pageable (the app's current one and a back step or two).
            while snaps.kept.len() > 8 {
                snaps.kept.pop_front();
            }
            (snaps.kept.len() - 1, 0)
        }
        Some(k) => {
            let mut it = k.split(':');
            let (Some("search"), Some(id), Some(at), None) = (it.next(), it.next().and_then(|v| v.parse::<u64>().ok()), it.next().and_then(|v| v.parse::<usize>().ok()), it.next()) else {
                return Err(Fault::Invalid);
            };
            // An old cursor (from before snapshots, or a search long gone): search again.
            let n = snaps.kept.iter().position(|s| s.id == id && s.text == text && s.scope == scope).ok_or(Fault::Stale)?;
            (n, at)
        }
    };
    let snap = &snaps.kept[n];
    let slice = &snap.hits[offset.min(snap.hits.len())..(offset + limit).min(snap.hits.len())];
    // Each field marks the words that searched it: plain words everywhere; from: only the
    // sender (and addresses), to: only the people, subject: only the subject.
    let plain: Vec<String> = p.terms.iter().map(|t| t.0.clone()).collect();
    let with = |extra: &[&Vec<String>]| -> Vec<String> { let mut v = plain.clone(); for e in extra { v.extend(e.iter().cloned()); } v };
    let subject_words = with(&[&p.filters.subject]);
    let sender_words = with(&[&p.filters.from]);
    let people_words = with(&[&p.filters.from, &p.filters.to]);
    // Ranked results are best first already (who the words name, who the mail is with, the
    // split, then the date): no "Top results" picked again over them, which read a hundred more
    // rows on every keystroke.
    let rows = hit_rows(st, slice)?;
    let own = st.every_own_address()?;
    let hits = rows
        .into_iter()
        .map(|row| {
            let r = |t: &str, w: &[String]| inbox_store::search::ranges(t, w);
            let (people, excerpt) = st.match_context(&row.key.account, &row.key.id, &people_words, &plain, &own)?;
            Ok(SearchHit {
                server: false,
                matches: Matches {
                    subject: r(&row.facts.subject, &subject_words),
                    sender: r(&row.facts.sender, &sender_words),
                    participants: r(&row.participants, &people_words),
                    preview: r(&row.facts.preview, &plain),
                    addresses: people.into_iter().map(|(name, address, ranges, sender)| AddressMatch { name, address, ranges, sender }).collect(),
                    body: excerpt.map(|(text, ranges)| Excerpt { text, ranges }),
                },
                row,
            })
        })
        .collect::<Result<Vec<_>, Fault>>()?;
    let end = offset + slice.len();
    Ok(SearchPage {
        revision,
        hits,
        total: snap.hits.len(),
        more: snap.capped,
        next: (end < snap.hits.len()).then(|| format!("search:{}:{end}", snap.id)),
        indexing: st.search_backlog()?,
        top: 0,
        changed: snap.revision != revision,
        rejected: snap.rejected.clone(),
        entities: if offset == 0 { snap.entities.clone() } else { vec![] },
        ranked: snap.ranked,
    })
}

pub(crate) fn preview(
    st: &Store,
    q: &ViewQuery,
    id: &str,
    limit: usize,
    revision: u64,
    ignore_fresh: bool,
) -> Result<Answer, Fault> {
    if q.at_revision.is_some_and(|r| r != revision) {
        return Err(Fault::Stale);
    }
    let now = LocalClock::now().now_ms;
    let mut sc = st.list_scope(scope(q), now)?;
    sc.ignore_fresh = ignore_fresh;
    let g = groups(st, q, sc)?;
    let section = g
        .groups
        .iter()
        .find(|s| s.spec.kind == SectionKind::Stack && s.spec.id == id)
        .ok_or(Fault::Invalid)?;
    let cards = st.segment(
        sc,
        filter(&section.facets, &g.all).as_deref(),
        None,
        0,
        limit.min(12),
        false,
    )?;
    let owners = owners(st, &st.shown_accounts()?)?;
    let mut addr = st.page_addresses(&cards)?;
    let members = cards
        .into_iter()
        .map(|(c, f)| {
            let a = addr
                .remove(&(c.account.clone(), c.id.clone()))
                .ok_or(Fault::Invalid)?;
            summary(st, c, now, f, a, &owners)
        })
        .collect::<Result<_, Fault>>()?;
    Ok(Answer::StackMembers {
        total: section.count.total,
        members,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use inbox_api::{
        ActionKind, ActionSlot, AplosJob, DecidedBy, MailScope, PresetId, SidebarBucket,
        SuggestedAction, SummaryEligibility, ThreadSummary, TriageState,
    };
    use inbox_source as s;
    use inbox_store::triage::TriageRecord;
    use inbox_store::{ImapAccount, Store};

    #[test]
    fn records_bucket_returns_2000_receipts_in_one_read_well_under_frame_limit() {
        let dir = std::env::temp_dir().join(format!("inbox-list-2000-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut st = Store::create(&dir, None, true).expect("store");
        st.init_credentials().expect("credentials");
        st.init_google().expect("google");
        st.init_outbox().expect("outbox");
        st.init_submissions().expect("submissions");
        st.init_attachments().expect("attachments");
        st.init_search().expect("search");
        st.enable_projection(0).expect("projection");

        let folder = |key: &str, name: &str, role| s::Collection {
            key: key.into(),
            name: name.into(),
            role,
        };
        let work = s::Discovery {
            account: "work".into(),
            name: "Work".into(),
            source_kind: "imap".into(),
            identity: s::Actor {
                name: "Jordan Ellis".into(),
                endpoint: Some("jordan@work.example".into()),
            },
            mark_hue: 0.5,
            filing: s::Filing::Folders,
            capabilities: vec![(s::Feature::Archive, s::Support::Native)],
            stream: "main".into(),
            collections: vec![
                folder("work:inbox", "Inbox", s::Role::Inbox),
                folder("work:all", "All Mail", s::Role::All),
            ],
            label_colors: vec![],
        };
        let server = ImapAccount {
            name: "work".into(),
            display: "Work".into(),
            host: "imap.work.example".into(),
            port: 993,
            tls: "implicit".into(),
            user: "jordan@work.example".into(),
            ca: None,
            credential: "none".into(),
            file: true,
            caps: String::new(),
            oauth: None,
            writes: false,
            imap_public: false,
            smtp_public: false,
        };
        st.add_imap(&server, &work).expect("account");

        let now = 1_760_000_000_000_i64;
        let long_preview = "Thank you for your order with Northwind Cloud Services. Invoice #INV-2026-99412 has been paid in full ($149.99 USD via Visa ending in 4242). Billing period covers Oct 1 through Oct 31, including compute, storage, and managed database backups. Download your itemized PDF receipt anytime from your billing portal.";
        // 1,999 receipts on the same UTC day + 1 "Today" heading = 2,000 rows in ONE read.
        let mut changes = Vec::with_capacity(3998);
        for i in 0..1999usize {
            let cid = format!("rec-{i:04}");
            let at = now - (i as i64) * 1_000;
            changes.push(s::Change::Conversation(s::Conversation {
                key: cid.clone(),
                title: format!("Receipt from Merchant {i:04} — Order #ORD-{i:06} ($149.99)"),
                last_ms: at,
                category: "Updates".into(),
                team: false,
            }));
            changes.push(s::Change::Entry(s::Entry {
                size_estimate: Some(18_432),
                key: format!("{cid}-m0"),
                conversation: cid,
                author: s::Actor {
                    name: format!("Merchant {i:04} Billing"),
                    endpoint: Some(format!("billing-{i:04}@merchant.example")),
                },
                to: vec![s::Actor {
                    name: "Jordan Ellis".into(),
                    endpoint: Some("jordan@work.example".into()),
                }],
                cc: vec![s::Actor {
                    name: "Finance Team".into(),
                    endpoint: Some("finance@work.example".into()),
                }],
                date_ms: at,
                preview: long_preview.to_owned(),
                unread: i % 5 == 0,
                starred: i % 17 == 0,
                collections: vec!["work:inbox".into(), "work:all".into()],
                parts: vec![],
                quoted: None,
                invite: None,
            }));
        }
        st.ingest(
            "work",
            "main",
            s::ChangePage {
                changes,
                end: s::PageEnd::Complete("1".into()),
            },
        )
        .expect("ingest 2000 receipts");

        let mut act_pay = SuggestedAction::new(
            "pay",
            ActionKind::PayInvoice,
            ActionSlot::RowPrimary,
            "Pay invoice",
        );
        act_pay.url = Some("https://billing.merchant.example/invoices/INV-2026-99412".into());
        act_pay.detail = Some("Open the merchant invoice portal to pay $149.99".into());
        let mut act_link = SuggestedAction::new(
            "receipt",
            ActionKind::OpenLink,
            ActionSlot::RowSecondary,
            "View receipt",
        );
        act_link.url = Some("https://billing.merchant.example/receipts/ORD-99412".into());

        for i in 0..1999usize {
            let cid = format!("rec-{i:04}");
            let rec = TriageRecord {
                account: "work".into(),
                conversation: cid.clone(),
                job: AplosJob::Record,
                bucket: SidebarBucket::ReceiptsRecords,
                section: None,
                state: TriageState::Ready,
                decided_by: DecidedBy::Decisions,
                confidence: 0.96,
                sure: true,
                short_summary: Some(format!("Paid $149.99 to Merchant {i:04} for monthly cloud invoice")),
                why: Some("Payment receipt with itemized invoice total and billing period".into()),
                quote: Some("Invoice #INV-2026-99412 has been paid in full ($149.99 USD).".into()),
                model: Some("test-model".into()),
                prompt_version: crate::ai::heuristic::TRIAGE_VERSION,
                row_actions: vec![act_pay.clone()],
                reader_actions: vec![act_pay.clone(), act_link.clone()],
                summary: Some(ThreadSummary {
                    lead: format!("Receipt for $149.99 from Merchant {i:04} covering October cloud services."),
                    bullets: vec![
                        "Amount paid: $149.99 USD via Visa ending in 4242".into(),
                        "Billing period: Oct 1 – Oct 31, itemized PDF available".into(),
                    ],
                    hero: None,
                    facts: vec![],
                    open_questions: vec![],
                    settled: vec![],
                    eligibility: SummaryEligibility::Recommended,
                    provenance_msg_id: Some(format!("{cid}-m0")),
                }),
                ..TriageRecord::default()
            };
            st.put_thread_triage(&rec, None, now).expect("triage");
        }

        let clock = LocalClock::new(now, 0);
        // Default layout (`PresetId::Column`): 1 heading + 1,999 receipts = 2,000 rows in ONE read.
        let mut q = ViewQuery::new(PresetId::Column);
        q.route.scope = MailScope::Mailbox(inbox_core::model::MailboxId::new(
            inbox_core::views::BUCKET_RECORDS.to_owned(),
        ));
        q.limit = 2000;

        let mut page = view(&st, &q, clock, 1, false).expect("2000-row single read");
        assert_eq!(page.rows_total, 2000);
        assert_eq!(page.rows.len(), 2000, "all 2,000 rows (1 heading + 1,999 receipts) must arrive in one read");
        assert!(page.next.is_none(), "single 2,000-row read must have no continuation cursor");

        // Verify chunked `page_addresses` populated senders, recipients, and triage across every chunk boundary.
        let thread_rows: Vec<&Summary> = page
            .rows
            .iter()
            .filter_map(|r| match r {
                Row::Thread(s) => Some(s),
                _ => None,
            })
            .collect();
        assert_eq!(thread_rows.len(), 1999);
        for idx in [0usize, 199, 200, 999, 1998] {
            let s = thread_rows[idx];
            assert!(!s.participants.is_empty(), "row {idx} missing participants");
            assert!(!s.people.is_empty(), "row {idx} missing people");
            let tri = s.triage.as_ref().expect("row triage");
            assert!(tri.short_summary.is_some(), "row {idx} missing short_summary");
            assert!(!tri.row_actions.is_empty(), "row {idx} missing row_actions");
        }

        // Replace the 1 heading with a 2,000th full receipt row so the JSON measurement covers
        // 2,000 rich receipt threads with summaries, actions, and long previews.
        page.rows[0] = page.rows[1].clone();
        let wire_bytes = serde_json::to_vec(&Answer::View(page)).expect("serialize Answer::View");
        eprintln!(
            "records_bucket 2000 receipts JSON size: {} bytes ({:.2} MiB) vs FRAME_LIMIT {} bytes ({:.1} MiB)",
            wire_bytes.len(),
            wire_bytes.len() as f64 / (1024.0 * 1024.0),
            inbox_api::wire::FRAME_LIMIT,
            inbox_api::wire::FRAME_LIMIT as f64 / (1024.0 * 1024.0),
        );
        assert!(
            wire_bytes.len() < inbox_api::wire::FRAME_LIMIT / 2,
            "2,000 rich receipts JSON ({} bytes) must stay well under half of FRAME_LIMIT ({} bytes)",
            wire_bytes.len(),
            inbox_api::wire::FRAME_LIMIT / 2,
        );

        // Non-Receipts scopes must still clamp to 200 rows.
        let mut live_q = ViewQuery::new(PresetId::Column);
        live_q.route.scope = MailScope::Mailbox(inbox_core::model::MailboxId::new("@live".to_owned()));
        live_q.limit = 2000;
        let live_page = view(&st, &live_q, clock, 1, false).expect("live read");
        assert_eq!(live_page.rows.len(), 200, "non-Receipts scope must stay capped at 200");
        assert!(live_page.next.is_some());
        drop(st);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
