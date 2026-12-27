//! The impostor guard (round 24): a message that looks like someone it isn't gets one calm line
//! in the reader (the app words it from `inbox_api::Impostor`). Three signs, each rare on
//! purpose, since a false alarm on honest mail teaches people to ignore the line:
//! - the sender's name is someone the person writes to, at an address they've never written to;
//! - the sender's domain looks like one the person writes to, one of their own, or a well-known
//!   one, without being it ("paypa1.com", "rnicrosoft.com", "paypal-billing.com");
//! - on Google (whose server always says what authenticated a message) nothing authenticated
//!   it, the person has never written to the sender, and it asks for money or a password.
//!
//! And one that's never honest: a stranger's mail in this app's own name that asks for either.
//!
//! Read on the server that answers the reader, from its own tables; nothing is kept.

use inbox_api::{ActionKind, ConfirmationPolicy, Header, Impostor, SuggestedAction};
use inbox_store::Store;
use std::{
    collections::HashMap,
    sync::{Arc, LazyLock, Mutex},
    time::{Duration, Instant},
};

/// What the guard keeps for a minute: the domains an account writes to (as registrable domains),
/// and what it made of each sender (`sender_sign`). Read per row of a list and per message of a
/// page, both would otherwise be several queries and a few hundred comparisons each time. Poisoned
/// or full, the guard goes on without it.
struct Kept<T>(LazyLock<Mutex<HashMap<String, (Instant, T)>>>, usize);
const KEEP: Duration = Duration::from_secs(60);
static WRITTEN: Kept<Arc<Vec<String>>> = Kept(LazyLock::new(|| Mutex::new(HashMap::new())), 64);
static BORROWERS: Kept<Option<String>> = Kept(LazyLock::new(|| Mutex::new(HashMap::new())), 1024);
static SENDERS: Kept<Option<Sign>> = Kept(LazyLock::new(|| Mutex::new(HashMap::new())), 4096);

impl<T: Clone> Kept<T> {
    fn get(&self, key: &str) -> Option<T> {
        let kept = self.0.lock().ok()?;
        let (at, value) = kept.get(key)?;
        (at.elapsed() < KEEP).then(|| value.clone())
    }
    fn put(&self, key: String, value: T) {
        if let Ok(mut kept) = self.0.lock() {
            if kept.len() >= self.1 {
                kept.clear();
            }
            kept.insert(key, (Instant::now(), value));
        }
    }
}

/// What a sender's name and address say on their own, before the message is read.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Sign {
    /// Someone the person writes to, at another address. `namesake`: as likely someone else of
    /// that name (the one they know is on a free mailbox, this one at a company), or that person
    /// at a company they write to anyway.
    Name { usual: String, namesake: bool },
    /// A look-alike domain. `sure`: enough by itself; else only with a message that asks for money or a
    /// password, since honest companies have such names too, and without that it's what `or` says.
    Lookalike { domain: String, like: String, sure: bool, or: Box<Sign> },
    /// A sender the person has never written to, with nothing odd about its name.
    Stranger,
}

/// Whether a row's newest message could warn (`Impostor::warns`), from its sender as the row has
/// it: false for nearly every row, and then the message isn't read (`check` needs its text).
pub(crate) fn worth_reading(store: &Store, a: &str, name: &str, address: Option<&str>, owners: &[String]) -> bool {
    let sign = address.and_then(|address| sender_sign(store, a, name, address, owners));
    matches!(sign, Some(Sign::Lookalike { .. } | Sign::Name { .. })) || sign.is_some() && as_the_app(name)
}

/// Why message `header` of account `a` looks like someone it isn't, or None (nearly always).
/// `from_raw` is the sender's name exactly as the message gave it; `owners` the account's own
/// addresses. Any store error means None.
pub(crate) fn check(store: &Store, a: &str, header: &Header, from_raw: &str, owners: &[String]) -> Option<Impostor> {
    crate::break_on_purpose("guard", header.text.as_deref().unwrap_or(&header.preview));
    let address = header.from.address.as_deref()?.trim();
    let sign = sender_sign(store, a, &header.from.name, address, owners)?;
    // A list's mail, or a relay's ("Ana via Example"), says it is one, and a name says little there.
    // Whoever writes the mail writes that too, so it counts only with what they can't write (`vouched`),
    // and never against a look-alike domain or for mail nothing authenticated.
    let listed = header.unsubscribe.is_some() || via(from_raw) || via(&header.from.name);
    // Read once, and only where it's the message that settles it.
    let wants = std::cell::LazyCell::new(|| asks(&all_of(store, a, &header.id, header.text.as_deref().unwrap_or(&header.preview))));
    if as_the_app(&header.from.name) && wants.is_some() {
        return Some(Impostor::Lookalike { domain: registrable(domain_of(&address.to_ascii_lowercase())), like: APP.to_owned() });
    }
    let sign = match sign {
        Sign::Lookalike { domain, like, sure, .. } if sure || wants.is_some() => return Some(Impostor::Lookalike { domain, like }),
        Sign::Lookalike { or, .. } => *or,
        sign => sign,
    };
    match sign {
        Sign::Name { usual, namesake } if !listed || !vouched(store, a, &header.id, address, owners, wants.is_some()) => Some(Impostor::Name { usual, asks: if namesake { None } else { *wants } }),
        // Nothing authenticated it, and it asks for money or a password.
        _ => {
            if !matches!(store.is_google(a), Ok(true)) || !matches!(store.auth_read(a, &header.id), Ok(Some(d)) if d.is_empty()) {
                return None;
            }
            let domain = registrable(domain_of(&address.to_ascii_lowercase()));
            wants.map(|money| Impostor::Unverified { domain, money })
        }
    }
}

/// All a message says, as somebody looking at it reads it: its subject, its plain text and its HTML, whichever of them
/// the reader shows, and what they quote. A sender can write in each what the other doesn't say.
/// `text`: what is known of it before its parts are here.
fn all_of(store: &Store, a: &str, id: &str, text: &str) -> Vec<String> {
    let mut out = vec![crate::shown::as_read(text)];
    for (html, text) in store.all_it_says(a, id).unwrap_or_default() {
        if html {
            out.extend(crate::shown::readings(&text).iter().map(|t| crate::shown::as_read(t)));
        } else {
            out.push(crate::shown::as_read(&text));
        }
    }
    out
}

/// Whether mail that says it's a list's is from where such mail is known to come from, by what its sender
/// can't write: the person's own company, or one they write to; and where it asks for neither money nor
/// a password, an address whose mail they've had for a week, or a service that sends other people's
/// mail. Never a free mailbox, which sends for nobody else.
fn vouched(store: &Store, a: &str, id: &str, address: &str, owners: &[String], asks: bool) -> bool {
    let address = address.to_ascii_lowercase();
    let reg = registrable(domain_of(&address));
    let confirmed = store.auth_read(a, id).unwrap_or_default();
    // Its headers were read, and nothing confirmed it's from there; or not read, and it asks.
    if FREE_MAIL.contains(&reg.as_str()) || confirmed.as_deref().map_or(asks, |d| registrable(d) != reg) {
        return false;
    }
    same_organisation(&address, owners)
        || written_domains(store, a).contains(&reg)
        || !asks && (store.heard_a_week_before(a, &address, id).unwrap_or(false) || confirmed.is_some() && (BRANDS.contains(&reg.as_str()) || crate::ai::kind_memory::is_shared_or_esp_domain(&reg)))
}

/// What is known of whoever sent a bill, so of how near a button to pay it may stand.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Payer {
    /// Nobody confirmed who sent it.
    Unconfirmed,
    /// Confirmed, and new here, under a name that another domain writes under too: said on its row,
    /// and it isn't paid from the app. Which of the two is the real one can't be told (a scam may
    /// come before the company's first bill), so both rows say the same of themselves.
    Borrowed { from: String, other: String },
    /// Confirmed, and new here, as any honest first bill is and any scam from an address of its own:
    /// it can be paid once the mail is open, not from its row.
    New,
    /// Mail confirmed to be from exactly this domain came a week before it or more, and was kept.
    Known,
}

/// How long before a bill its sender's domain must have been here.
const KNOWN_FOR: i64 = 7 * inbox_core::time::DAY_MS;
/// `Payer` of the newest message a conversation has from somebody else. Whatever can't be read counts
/// against it.
pub(crate) fn payer(store: &Store, a: &str, conversation: &str) -> Payer {
    let Ok(Some((message, from))) = store.newest_received(a, conversation) else { return Payer::Unconfirmed };
    let Ok(Some((domain, at))) = store.confirmed_sender(a, &message) else { return Payer::Unconfirmed };
    let name = name_of(&from);
    // A payment service sends for everybody: there it's the name that must have been here.
    let service = crate::ai::verify::PAYMENT_PROCESSORS.contains(&domain.as_str());
    if store.confirmed_by(a, &domain, service.then_some(name.as_str()), at - KNOWN_FOR).unwrap_or(false) {
        return Payer::Known;
    }
    let says_who = !name.contains('@') && name.split_whitespace().any(|w| w.chars().count() >= 3 && !GENERIC.contains(&w));
    if service || !says_who {
        return Payer::New;
    }
    let key = format!("{a}\n{message}\n{name}\n{domain}");
    let other = BORROWERS.get(&key).unwrap_or_else(|| {
        let other = store.name_confirmed_elsewhere(a, &name, &domain).unwrap_or(None);
        BORROWERS.put(key, other.clone());
        other
    });
    match other {
        Some(other) => Payer::Borrowed { from: domain, other },
        None => Payer::New,
    }
}

/// Marks a row's button to pay as one not to be offered there, unless its sender is known, and gives
/// what the row says when its sender's name is another's. It stays in the row's data without its page:
/// that there's a bill, and when its page was opened, is still so. Where the opened mail doesn't offer
/// it either, the button says why (`detail`). (Read only for a row that has one.)
pub(crate) fn pay_on_row(store: &Store, a: &str, conversation: &str, actions: &mut Vec<SuggestedAction>) -> Option<String> {
    if !pays(actions) || store.is_demo_account(a).unwrap_or(false) {
        return None;
    }
    let payer = payer(store, a, conversation);
    if payer == Payer::Known {
        return None;
    }
    let why = match &payer {
        Payer::Borrowed { from, other } => Some(format!("This bill came from {from}. {other} writes under the same name. Check which is the real one before you pay.")),
        Payer::Unconfirmed => Some("It couldn't be confirmed who sent this bill, so there's no Pay button.".to_owned()),
        _ => None,
    };
    for pay in actions.iter_mut().filter(|a| a.kind == ActionKind::PayInvoice) {
        (pay.confirm, pay.url, pay.detail) = (ConfirmationPolicy::Blocked, None, why.clone());
    }
    let Payer::Borrowed { other, .. } = payer else { return None };
    Some(format!("Name also used by {other}"))
}

/// Takes Accept and Decline off a row whose invitation is over, called off or for somebody else, or
/// isn't read yet: an answer goes to the organiser at once. `opened`: under the opened mail, which
/// reads the invitation itself, so only what is known to be past an answer goes.
pub(crate) fn rsvp_on_row(store: &Store, a: &str, conversation: &str, actions: &mut Vec<SuggestedAction>, now_ms: i64, opened: bool) {
    let rsvp = |x: &SuggestedAction| matches!(x.kind, ActionKind::RsvpAccept | ActionKind::RsvpDecline | ActionKind::RsvpMaybe);
    if !actions.iter().any(rsvp) || store.is_demo_account(a).unwrap_or(false) {
        return;
    }
    let open = store.triage_input_entry(a, conversation).ok().flatten().and_then(|m| store.invitation_open(a, &m, now_ms).ok().flatten());
    // (A copy of another computer's mailbox: that one reads them, and only its own rows know.)
    let elsewhere = || store.repl_position(a).ok().flatten().is_some();
    if !open.unwrap_or_else(|| opened || elsewhere()) {
        actions.retain(|x| !rsvp(x));
    }
}

/// The same under the opened mail, where the question that names the site is enough for a new sender.
pub(crate) fn pay_in_mail(store: &Store, a: &str, conversation: &str, actions: &mut Vec<SuggestedAction>) {
    if pays(actions) && !store.is_demo_account(a).unwrap_or(false) && !matches!(payer(store, a, conversation), Payer::Known | Payer::New) {
        actions.retain(|a| a.kind != ActionKind::PayInvoice);
    }
}

fn pays(actions: &[SuggestedAction]) -> bool {
    actions.iter().any(|a| a.kind == ActionKind::PayInvoice && a.confirm != ConfirmationPolicy::Blocked)
}

/// Money that can't be called back once it's gone.
const UNTRACEABLE: &[&str] = &["gift card", "itunes card", "western union", "moneygram", "bitcoin", "btc wallet", "crypto wallet", "send money", "change of bank", "new bank account"];

/// Whether a message asks for a password, or for money the way nobody honest does, whoever sent it. In
/// an account's first minutes the sent mail isn't here yet, and `check` can't know whom a name belongs
/// to. A plumber's first invoice has its bank details at the foot: that isn't it.
pub(crate) fn wants_money_or_password(store: &Store, a: &str, id: &str, text: &str) -> bool {
    let all = all_of(store, a, id, text);
    UNTRACEABLE.iter().chain(CREDENTIALS).any(|p| all.iter().any(|text| text.contains(p)))
}

/// `Sign` of a sender, None for the person themself and anyone they have written to.
fn sender_sign(store: &Store, a: &str, name: &str, address: &str, owners: &[String]) -> Option<Sign> {
    let addr = address.trim().to_ascii_lowercase();
    if addr.is_empty() || !addr.contains('@') || owners.iter().any(|o| o.trim().eq_ignore_ascii_case(&addr)) {
        return None;
    }
    // Asked each time: writing to someone settles it at once.
    if store.has_written_to(a, &addr).unwrap_or(true) {
        return None;
    }
    let name = name_of(name);
    let key = format!("{a}\n{addr}\n{name}");
    if let Some(kept) = SENDERS.get(&key) {
        return kept;
    }
    let sign = read_sign(store, a, &name, &addr, owners);
    SENDERS.put(key, sign.clone());
    sign
}

fn read_sign(store: &Store, a: &str, name: &str, addr: &str, owners: &[String]) -> Option<Sign> {
    let domain = domain_of(addr);
    let reg = registrable(domain);
    let own: Vec<String> = owners.iter().map(|o| registrable(domain_of(o.trim()))).collect();
    // A domain that looks like one they know: theirs, one they write to, or a brand's.
    let mut like: Option<(String, bool)> = None;
    let written = written_domains(store, a);
    if !own.contains(&reg) && !REAL.contains(&reg.as_str()) {
        if !written.iter().any(|w| w == &reg) {
            for r in own.iter().map(String::as_str).chain(written.iter().map(String::as_str)).chain(BRANDS.iter().copied()) {
                if r == reg.as_str() {
                    // A brand's own domain looks like nothing but itself.
                    like = None;
                    break;
                }
                match looks_like(domain, &reg, r) {
                    Some(true) if !matches!(like, Some((_, true))) => like = Some((r.to_owned(), true)),
                    Some(false) if like.is_none() => like = Some((r.to_owned(), false)),
                    _ => {}
                }
            }
        }
    }
    // Before the name: somebody they know at such a domain is a sign more, never one less.
    if let Some((like, sure)) = like {
        let or = Box::new(if sure { Sign::Stranger } else { name_sign(store, a, name, addr, owners, &reg, &written) });
        return Some(Sign::Lookalike { domain: reg, like, sure, or });
    }
    Some(name_sign(store, a, name, addr, owners, &reg, &written))
}

/// `Sign::Name`, or `Sign::Stranger`.
fn name_sign(store: &Store, a: &str, name: &str, addr: &str, owners: &[String], reg: &str, written: &[String]) -> Sign {
    // A name the person writes to, at an address they have never written to: the name as it is,
    // else as it looks ("An\u{430} Ruiz" with a Cyrillic letter in it).
    let free = |d: &str| FREE_MAIL.contains(&d);
    let looks: String = inbox_store::people::fold(name).chars().map(latin).collect();
    // And who it says it is from, where it says through what as well ("Ana Ruiz via Team"): that is
    // the name shown over the mail.
    let names = std::iter::once(name).chain((looks != name).then_some(looks.as_str())).flat_map(|n| std::iter::once(n).chain(before_via(n)));
    for name in names.filter(|n| counts(n)) {
        for u in store.written_by_name(a, name).unwrap_or_default() {
            if u == addr || owners.iter().any(|o| o.trim().eq_ignore_ascii_case(&u)) {
                continue;
            }
            let their = registrable(domain_of(&u));
            // Their company's other domain ("acme.com", "acme.co.uk").
            if !free(reg) && (their == reg || parts(&their).0 == parts(reg).0) {
                continue;
            }
            let namesake = !free(reg) && (free(&their) || written.iter().any(|w| w == reg));
            return Sign::Name { usual: u, namesake };
        }
    }
    Sign::Stranger
}

/// This app, which writes to nobody. By its whole name: there are honest firms called Aplos.
const APP: &str = "Aplos Mail";
fn as_the_app(name: &str) -> bool {
    let looks: String = inbox_store::people::fold(&name_of(name)).chars().map(latin).collect();
    looks.contains("aplos mail") || looks.contains("aplosmail")
}

/// The address's domain: what follows its last '@'.
fn domain_of(address: &str) -> &str {
    address.rsplit_once('@').map_or("", |(_, domain)| domain)
}

/// The domain's registrable part by the public suffix list: "a.b.example.co.uk" is
/// "example.co.uk", "mail.sydney.edu.au" is "sydney.edu.au", lower case.
fn registrable(domain: &str) -> String {
    let domain = domain.trim_end_matches('.').to_ascii_lowercase();
    inbox_domain::registrable(&domain).unwrap_or(domain)
}

/// Whether a sender name says it came through a list ("Ana via Example").
fn via(name: &str) -> bool {
    name.to_ascii_lowercase().contains(" via ")
}
/// Whom a name with a "via" is about ("ana ruiz" of "ana ruiz via team" or "ana ruiz (via team)"), lower
/// case as `name_of` gives it.
fn before_via(name: &str) -> Option<&str> {
    let at = name.find(" via ").into_iter().chain(name.find(" (via ")).min()?;
    Some(name[..at].trim().trim_matches(['"', '\''])).filter(|n| !n.is_empty())
}

/// The name as the guard reads it: as a row shows it (no quotes of any kind around it, no invisible signs,
/// no address after it), lower case, single spaces. Whoever writes the mail writes the name.
fn name_of(raw: &str) -> String {
    let shown = inbox_store::text::clean_name(raw, None);
    shown.as_deref().unwrap_or(raw).to_lowercase().trim().trim_matches(['"', '\'']).split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Words that name a company, a team or a mailbox rather than a person.
const GENERIC: &[&str] = &[
    "support", "team", "service", "services", "billing", "account", "accounts", "security", "notifications", "notification", "info", "admin", "help", "desk", "customer", "sales",
    "orders", "no", "reply", "noreply", "news", "newsletter", "alerts", "updates", "store", "shop", "the", "from", "at", "via", "mail", "office", "hr", "payroll", "it",
    "school", "university", "college", "academy", "medical", "clinic", "health", "dental", "hospital", "bank", "credit", "union", "insurance", "corp", "inc", "llc", "ltd", "company", "group",
    "partners", "club", "church", "hotel", "airlines", "energy", "electric", "gas", "water", "management", "properties", "agency", "foundation", "council", "city", "county", "department",
];

/// Whether a name is specific enough to stand for someone: two words, letters only, long enough,
/// and not a company or a mailbox.
fn counts(name: &str) -> bool {
    let words: Vec<&str> = name.split_whitespace().collect();
    words.len() >= 2
        && name.chars().count() >= 5
        && !name.contains('@')
        && words.iter().all(|w| w.chars().filter(|c| c.is_alphabetic()).count() >= 2 && !w.chars().any(|c| c.is_ascii_digit()))
        && !words.iter().any(|w| GENERIC.contains(w))
}

/// Whether an address is at the same organisation as one of the account's own: the same domain, and
/// not a mailbox provider's.
pub(crate) fn same_organisation(address: &str, owners: &[String]) -> bool {
    let theirs = registrable(domain_of(&address.trim().to_ascii_lowercase()));
    // Two people with a mailbox at the same provider have nothing to do with each other.
    let provider = FREE_MAIL.contains(&theirs.as_str()) || inbox_api::providers::by_domain(&theirs).is_some() || inbox_api::providers::of_address(address.trim()).is_some();
    !theirs.is_empty() && !provider && owners.iter().any(|o| registrable(domain_of(&o.trim().to_ascii_lowercase())) == theirs)
}

/// Domains that are a whole mailbox provider: another address there is still unusual.
const FREE_MAIL: &[&str] = &[
    "gmail.com", "googlemail.com", "outlook.com", "hotmail.com", "live.com", "msn.com", "yahoo.com", "ymail.com", "icloud.com", "me.com", "mac.com", "aol.com", "proton.me",
    "protonmail.com", "gmx.com", "gmx.de", "web.de", "mail.com", "zoho.com", "fastmail.com", "hey.com", "yandex.ru", "qq.com", "163.com",
];

/// Domains whose name an impostor would borrow.
const BRANDS: &[&str] = &[
    "paypal.com", "apple.com", "icloud.com", "google.com", "gmail.com", "microsoft.com", "outlook.com", "office.com", "live.com", "amazon.com", "netflix.com", "facebook.com",
    "instagram.com", "whatsapp.com", "linkedin.com", "dropbox.com", "docusign.com", "docusign.net", "chase.com", "wellsfargo.com", "bankofamerica.com", "citibank.com",
    "americanexpress.com", "capitalone.com", "coinbase.com", "binance.com", "stripe.com", "github.com", "adobe.com", "ebay.com", "fedex.com", "dhl.com", "usps.com", "irs.gov",
    "spotify.com", "steampowered.com", "steamcommunity.com", "twitter.com", "zoom.us", "slack.com", "intuit.com", "venmo.com", "revolut.com", "hsbc.com", "barclays.co.uk",
    "santander.co.uk", "natwest.com",
];

/// Real companies whose domain is a letter from a brand's, or a brand's own second domain that
/// would read as someone borrowing its name.
const REAL: &[&str] = &[
    "cloud.com", "pcloud.com", "hicloud.com", "ncloud.com", "qcloud.com", "ycloud.com", "strike.com", "stripes.com", "officer.com", "offices.com", "lithub.com", "gitub.com", "citicbank.com",
    "finance.com", "revolt.com", "payments-amazon.com", "amazon-services.com", "amaron.com",
];

/// The registrable domains of the addresses the person writes to (empty when the store cannot
/// answer), kept per account for a minute.
fn written_domains(store: &Store, a: &str) -> Arc<Vec<String>> {
    if let Some(domains) = WRITTEN.get(a) {
        return domains;
    }
    let mut domains: Vec<String> = store.written_domains(a).unwrap_or_default().iter().map(|d| registrable(d)).collect();
    domains.sort_unstable();
    domains.dedup();
    let domains = Arc::new(domains);
    WRITTEN.put(a.to_owned(), Arc::clone(&domains));
    domains
}

/// Words an impostor adds to a brand's name to sound like the part of it that writes about money
/// and passwords. Without one, "slack-edge.com" and "whats-on-netflix.com" are somebody honest.
const LURES: &[&str] = &[
    "account", "accounts", "alert", "alerts", "auth", "billing", "confirm", "customer", "customers", "help", "helpdesk", "id", "invoice", "invoices", "limited", "login", "notice", "password",
    "payment", "payments", "recovery", "refund", "refunds", "resolution", "safe", "secure", "security", "service", "services", "signin", "support", "team", "unlock", "update", "updates",
    "verification", "verify", "wallet",
];

/// Brands too short for the added-word rule's length, whose letters are nobody's word.
const SHORT_BRANDS: &[&str] = &["dhl", "irs", "usps", "hsbc", "ebay"];

/// Whether `r`, a domain the person writes to, one of theirs or a brand's, looks like `reg`,
/// the sender's, without being it: Some(true) when the name alone settles it, Some(false) when an
/// honest company could have it too. Measured on the 200,000 most visited domains, Some(true)
/// falls only on names that borrow a brand's.
fn looks_like(full: &str, reg: &str, r: &str) -> Option<bool> {
    let full = decoded(full);
    let reg = decoded(reg);
    let (label, suffix) = parts(&reg);
    let (label_r, suffix_r) = parts(r);
    let brand = BRANDS.contains(&r);
    // A brand's whole name under someone else's: "paypal.com.secure-login.net".
    if brand
        && let Some(under) = full.strip_suffix(reg.as_str())
        && format!(".{under}").contains(&format!(".{r}."))
    {
        return Some(true);
    }
    if label == label_r {
        // The same name under another ending: the company in another country ("amazon.com.br").
        return None;
    }
    // The same letters after the look-alike substitutions: "paypa1", "rnicrosoft". A hyphen more
    // or less is a brand's impostor, but anyone else's own second domain ("acme-inc.com"); and
    // two letters that read as one ("clean", "dean") are a sign only against a brand.
    if label_r.chars().count() >= 4 && skeleton(label, brand) == skeleton(label_r, brand) {
        let hyphen_only = label.replace('-', "") == label_r.replace('-', "");
        return (brand || !hyphen_only).then_some(true);
    }
    // One typo in a long name. A letter doubled, or two swapped, is a slip of the hand on that
    // name ("paypall", "gooogle"); another letter can be another company ("strike", "pcloud"), or
    // another word ("harborrail", "harbormail"). Of the names a person knows, which are fewer than the
    // brands' near misses, one left out or put in inside the name is a sign too ("brightwatr"), but not
    // at its end ("fieldnotes").
    let (n, n_r) = (label.chars().count(), label_r.chars().count());
    if suffix == suffix_r && n_r >= 6 && n.abs_diff(n_r) <= 1 && distance(label, label_r) == 1 {
        return Some(slip(label, label_r) || !brand && inside(label, label_r));
    }
    // A brand's name with nothing but lures added: "paypal-billing", "secure-chase", and
    // "paypa1-billing". Any other word with it makes it somebody's own name ("big-apple-services",
    // "acme-office-service": "office" is a word first).
    if brand && label_r != "office" && (n_r >= 5 || SHORT_BRANDS.contains(&label_r)) {
        let is_brand = |p: &str| p == label_r || (n_r >= 5 && skeleton(p, true) == skeleton(label_r, true));
        let added: Vec<&str> = label.split('-').filter(|p| !is_brand(p)).collect();
        if added.len() < label.split('-').count() && !added.is_empty() && added.iter().all(|p| LURES.contains(p)) {
            return Some(true);
        }
    }
    None
}

/// Whether one name is the other with a letter left out that is neither its first nor its last.
fn inside(a: &str, b: &str) -> bool {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let (short, long) = if a.len() < b.len() { (a, b) } else { (b, a) };
    long.len() == short.len() + 1 && (1..short.len()).any(|i| long[..i] == short[..i] && long[i + 1..] == short[i..])
}

/// Whether two names one edit apart differ by a letter typed twice (or once for twice), or by two
/// neighbours swapped.
fn slip(a: &str, b: &str) -> bool {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    if a.len() == b.len() {
        let mut x = a.clone();
        let mut y = b.clone();
        x.sort_unstable();
        y.sort_unstable();
        return x == y;
    }
    let runs = |v: &[char]| {
        let mut v = v.to_vec();
        v.dedup();
        v
    };
    runs(&a) == runs(&b)
}

/// The domain with each punycode label decoded to the letters it stands for ("xn--pypal-4ve"
/// is "pаypal"); a label that doesn't decode keeps its letters.
fn decoded(domain: &str) -> String {
    domain
        .split('.')
        .map(|label| match label.strip_prefix("xn--") {
            Some(rest) => idna::punycode::decode_to_string(rest).unwrap_or_else(|| label.to_owned()),
            None => label.to_owned(),
        })
        .collect::<Vec<_>>()
        .join(".")
}

/// A registrable domain's first label and the suffix registrable kept after it ("paypal",
/// "com"; "example", "").
fn parts(domain: &str) -> (&str, &str) {
    domain.split_once('.').unwrap_or((domain, ""))
}

/// The letter a look-alike Cyrillic or Greek one prints as.
fn latin(c: char) -> char {
    match c {
        'а' => 'a',
        'е' => 'e',
        'о' => 'o',
        'р' => 'p',
        'с' => 'c',
        'у' => 'y',
        'х' => 'x',
        'і' => 'i',
        'ј' => 'j',
        'ѕ' => 's',
        'ԁ' => 'd',
        'ɡ' => 'g',
        'ο' => 'o',
        'α' => 'a',
        'ν' => 'v',
        'τ' => 't',
        'ι' => 'i',
        'κ' => 'k',
        'ρ' => 'p',
        'һ' => 'h',
        'ԝ' => 'w',
        'ӏ' | 'ı' => 'i',
        'ϲ' => 'c',
        'χ' => 'x',
        'ѵ' => 'v',
        _ => c,
    }
}

/// A name's letters reduced to what they can be mistaken for: accents and look-alike alphabets,
/// digits for letters and no '-' or '_'. Against a brand, also i for l and the pairs that read as
/// one letter ("rn" for m), which real words have too.
fn skeleton(s: &str, brand: bool) -> String {
    let mapped: String = inbox_store::people::fold(s).chars().map(latin).collect();
    let letters: String = mapped
        .chars()
        .map(|c| match c {
            '0' => 'o',
            '1' | '|' => 'l',
            '5' => 's',
            '3' => 'e',
            '@' => 'a',
            'i' if brand => 'l',
            c => c,
        })
        .collect::<String>()
        .replace(['-', '_'], "");
    if brand { letters.replace("rn", "m").replace("vv", "w").replace("cl", "d") } else { letters }
}

/// The Damerau–Levenshtein distance keeping the optimal string alignment (one adjacent swap
/// counts as one): 1 for "paypall" or "gooogle".
fn distance(a: &str, b: &str) -> usize {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let mut d = vec![vec![0; b.len() + 1]; a.len() + 1];
    for (i, row) in d.iter_mut().enumerate() {
        row[0] = i;
    }
    for (j, cell) in d[0].iter_mut().enumerate() {
        *cell = j;
    }
    for i in 1..=a.len() {
        for j in 1..=b.len() {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            let mut best = (d[i - 1][j] + 1).min(d[i][j - 1] + 1).min(d[i - 1][j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                best = best.min(d[i - 2][j - 2] + 1);
            }
            d[i][j] = best;
        }
    }
    d[a.len()][b.len()]
}

/// Phrases that ask for money.
const MONEY: &[&str] = &[
    "wire transfer", "bank transfer", "gift card", "itunes card", "western union", "moneygram", "bitcoin", "btc wallet", "crypto wallet", "send money", "transfer the funds",
    "transfer funds", "make a payment", "bank details", "banking details", "routing number", "change of bank", "new bank account",
    "outstanding invoice", "overdue invoice", "pay the invoice", "urgent payment",
];

/// Phrases that ask for a password or a sign-in.
const CREDENTIALS: &[&str] = &[
    "verify your account", "confirm your account", "verify your identity", "confirm your identity", "enter your password", "confirm your password", "password expires",
    "password will expire", "login details", "log in to verify", "sign in to verify", "sign-in details", "account will be suspended", "account has been suspended",
    "account will be closed", "unusual sign-in", "update your payment", "update your billing",
];

/// Whether a message (`all_of`) asks for money (Some(true)) or for a password or a sign-in (Some(false));
/// None when it asks for neither.
fn asks(all: &[String]) -> Option<bool> {
    let any = |phrases: &[&str]| phrases.iter().any(|p| all.iter().any(|text| text.contains(p)));
    if any(MONEY) {
        Some(true)
    } else if any(CREDENTIALS) {
        Some(false)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use inbox_api::ActionSlot;
    use inbox_core::time::DAY_MS;
    use inbox_source as s;

    struct Dir(std::path::PathBuf);
    impl Drop for Dir {
        fn drop(&mut self) {
            let _removed = std::fs::remove_dir_all(&self.0);
        }
    }

    /// Days before the bill, name, domain, whether it's confirmed, and where it is: "inbox", "junk" or
    /// "trash", unread there or not.
    type Mail<'a> = (i64, &'a str, &'a str, bool, &'a str, bool);

    /// What a bill from `name` at `domain` may offer after `earlier` mail: (Pay on its row, Pay in the
    /// mail, what its row says).
    fn bill(test: &str, earlier: &[Mail<'_>], bill: (&str, &str, bool)) -> (bool, bool, Option<String>) {
        bill_in(test, earlier, bill, false)
    }

    /// The same, all of it in one conversation where `together`. A `domain` with an @ is a whole address.
    fn bill_in(test: &str, earlier: &[Mail<'_>], (name, domain, confirmed): (&str, &str, bool), together: bool) -> (bool, bool, Option<String>) {
        let dir = Dir(std::env::temp_dir().join(format!("inbox-payer-{}-{test}", std::process::id())));
        let mut st = Store::create(&dir.0, None, true).expect("a store");
        st.init_credentials().expect("credentials");
        st.init_google().expect("google");
        st.init_outbox().expect("outbox");
        st.init_submissions().expect("submissions");
        let a = format!("acct-{test}");
        let boxes = [("inbox", s::Role::Inbox), ("junk", s::Role::Junk), ("trash", s::Role::Trash)];
        st.register(&s::Discovery {
            account: a.clone(),
            name: "Home".into(),
            source_kind: "imap".into(),
            identity: s::Actor { name: "Ana".into(), endpoint: Some("ana@mail.example".into()) },
            mark_hue: 0.5,
            filing: s::Filing::Folders,
            capabilities: vec![],
            stream: "main".into(),
            collections: boxes.into_iter().map(|(n, role)| s::Collection { key: format!("{a}:{n}"), name: n.into(), role }).collect(),
            label_colors: vec![],
        })
        .expect("an account");
        let now = 1_797_552_000_000;
        let all = earlier.iter().copied().chain([(0, name, domain, confirmed, "inbox", true)]);
        let (mut changes, mut heads) = (vec![], vec![]);
        for (n, (days, name, domain, confirmed, place, unread)) in all.enumerate() {
            let (id, date_ms) = (format!("m{n}"), now - days * DAY_MS);
            let conversation = format!("c{}", if together { 0 } else { n });
            let address = if domain.contains('@') { domain.to_owned() } else { format!("billing@{domain}") };
            changes.push(s::Change::Conversation(s::Conversation { key: conversation.clone(), title: "A bill".into(), last_ms: date_ms, category: "People".into(), team: false }));
            changes.push(s::Change::Entry(s::Entry {
                size_estimate: None,
                key: id.clone(),
                conversation,
                author: s::Actor { name: name.into(), endpoint: Some(address) },
                to: vec![],
                cc: vec![],
                date_ms,
                preview: "Your bill is ready.".into(),
                unread,
                starred: false,
                collections: vec![format!("{a}:{place}")],
                parts: vec![],
                quoted: None,
                invite: None,
            }));
            heads.push((id, confirmed.then(|| domain.to_owned())));
        }
        let conversation = format!("c{}", if together { 0 } else { heads.len() - 1 });
        st.ingest(&a, "main", s::ChangePage { changes, end: s::PageEnd::Complete("1".into()) }).expect("the mail");
        for (id, authenticated) in heads {
            st.remember_headers(&a, &id, &s::MailHeaders { unsubscribe: None, unsubscribe_post: false, bcc: vec![], delivery_addresses: Default::default(), mid: format!("<{id}@{test}>"), refs: vec![], reply_to: vec![], subject: "A bill".into(), signals: Default::default(), authenticated }).expect("its headers");
        }
        let pay = || vec![SuggestedAction::new("p", ActionKind::PayInvoice, ActionSlot::RowPrimary, "Pay $64.20")];
        let (mut row, mut open) = (pay(), pay());
        let says = pay_on_row(&st, &a, &conversation, &mut row);
        assert_eq!(row.len(), 1, "that there's a bill is still known");
        assert!(pays(&row) || row[0].url.is_none(), "no way to its page");
        pay_in_mail(&st, &a, &conversation, &mut open);
        (pays(&row), pays(&open), says)
    }

    #[test]
    fn a_bill_is_paid_from_its_row_only_where_its_sender_was_here_a_week_before() {
        const UTILITY: &str = "Brightwater Utilities";
        const REAL: (&str, &str, bool) = (UTILITY, "brightwater.example", true);
        const THIEF: (&str, &str, bool) = (UTILITY, "evil.example", true);
        let was = |days, confirmed, place, unread| (days, UTILITY, "brightwater.example", confirmed, place, unread);
        let not = |_: &str, other: &str| Some(format!("Name also used by {other}"));
        // Known: read or not, and in the Trash once it was read.
        for (test, before) in [("known", was(30, true, "inbox", true)), ("week", was(7, true, "inbox", false)), ("paid", was(30, true, "trash", false))] {
            assert_eq!(bill(test, &[before], REAL), (true, true, None), "{test}");
        }
        // Not known: nothing before it, too lately, never confirmed, Spam, or deleted unread.
        assert_eq!(bill("first", &[], REAL), (false, true, None));
        for (test, before) in [("lately", was(6, true, "inbox", false)), ("unsure", was(30, false, "inbox", false)), ("spam", was(30, true, "junk", false)), ("unread", was(30, true, "trash", true))] {
            assert_eq!(bill(test, &[before], REAL), (false, true, None), "{test}");
        }
        // Nobody confirmed who sent this one.
        assert_eq!(bill("nobody", &[was(30, true, "inbox", false)], (UTILITY, "brightwater.example", false)), (false, false, None));
        // Its name is another's, however it's written; known only from Spam, it's nobody's.
        assert_eq!(bill("borrowed", &[was(3, true, "inbox", false)], THIEF), (false, false, not("evil.example", "brightwater.example")));
        assert_eq!(bill("shouted", &[was(30, true, "inbox", false)], ("BRIGHTWATER UTILITIES", "evil.example", true)), (false, false, not("evil.example", "brightwater.example")));
        // The scam came first, so the company is the new one: its row says no more than what's so, and
        // no more once it has been here a week, or once the scam is in Spam.
        let scam = |place| (3, UTILITY, "evil.example", true, place, false);
        assert_eq!(bill("scam-first", &[scam("inbox")], REAL), (false, false, not("brightwater.example", "evil.example")));
        assert_eq!(bill("scam-then-known", &[was(8, true, "inbox", false), scam("inbox")], REAL), (true, true, None));
        assert_eq!(bill("scam-in-spam", &[scam("junk")], REAL), (false, true, None));
        // The company's own mail came after the scam: the scam's row says it now.
        assert_eq!(bill("later", &[(-1, UTILITY, "brightwater.example", true, "inbox", false)], THIEF), (false, false, not("evil.example", "brightwater.example")));
        assert_eq!(bill("spammed", &[was(30, true, "junk", false)], THIEF), (false, true, None));
        // A name that says nobody is anybody's, and a company's second domain is known by itself.
        assert_eq!(bill("billing", &[(30, "Billing", "brightwater.example", true, "inbox", false)], ("Billing", "evil.example", true)), (false, true, None));
        assert_eq!(bill("second", &[was(30, true, "inbox", false), (20, UTILITY, "brightwater-pay.example", true, "inbox", false)], (UTILITY, "brightwater-pay.example", true)), (true, true, None));
        // A payment service is known by whom it sends for.
        assert_eq!(bill("service", &[(30, "Someone Else", "stripe.com", true, "inbox", false)], (UTILITY, "stripe.com", true)), (false, true, None));
        assert_eq!(bill("through", &[(30, UTILITY, "stripe.com", true, "inbox", false)], (UTILITY, "stripe.com", true)), (true, true, None));
    }

    /// Written under a known company's mail with the person's own address and a name that is relayed,
    /// a bill is judged by itself, not by the mail before it.
    #[test]
    fn a_bill_under_the_persons_own_address_is_no_companys() {
        let earlier = [(30, "Brightwater Utilities", "brightwater.example", true, "inbox", false)];
        let forged = |name| bill_in(name, &earlier, ("Brightwater Utilities via Billing", "ana@mail.example", false), true);
        let (row, mail, _) = forged("own-address");
        assert_eq!((row, mail), (false, false));
        // The person's own mail there isn't a bill of anybody's: the company's is the one looked at.
        let (row, mail, _) = bill_in("own-mail", &earlier, ("Ana", "ana@mail.example", false), true);
        assert!(!row && mail, "a first bill, paid from the mail");
    }

    /// One mail as the guard gets it. `confirmed`: what its server confirmed it's from, Some("") for nothing.
    struct Got<'a> {
        days: i64,
        name: &'a str,
        address: &'a str,
        text: &'a str,
        unsubscribe: bool,
        confirmed: Option<&'a str>,
        subject: &'a str,
        /// Its plain part and its HTML, where they are here; `text` is only its preview then.
        body: Option<(&'a str, &'a str)>,
    }

    /// What the guard says of each of `got`, in a Google account of sam@fieldnote.example, who has written
    /// to `known` (name, address).
    fn guarded(test: &str, known: &[(&str, &str)], got: &[Got<'_>]) -> Vec<Option<Impostor>> {
        looked_at(test, known, got).into_iter().map(|(said, _)| said).collect()
    }

    /// The same, and whether its pictures wait (`knowing::doubted`, asked before it's opened).
    fn looked_at(test: &str, known: &[(&str, &str)], got: &[Got<'_>]) -> Vec<(Option<Impostor>, bool)> {
        with_mail(test, known, got, |st, a| {
            let mut owners = HashMap::new();
            got.iter()
                .enumerate()
                .map(|(n, g)| {
                    let said = crate::read::newest_impostor(st, a, &format!("c-in{n}"), &["sam@fieldnote.example".to_owned()]).expect("the guard");
                    // The notice of a new mail has the name as the mail gave it, and holds back what the row warns of.
                    let start = st.message_start(a, format!("in{n}")).expect("read").expect("there");
                    let now = 1_797_552_000_000;
                    let held = crate::list::guard_holds(st, a, start, "Sign in to Harbor", now, now, &["sam@fieldnote.example".to_owned()]);
                    assert!(held || !said.as_ref().is_some_and(Impostor::warns), "{}: {said:?}", g.name);
                    (said, crate::knowing::doubted(st, &mut owners, a, &format!("in{n}"), g.name, Some(g.address), g.text))
                })
                .collect()
        })
    }

    /// `look` at the mailbox `guarded` describes, and its account's id.
    fn with_mail<T>(test: &str, known: &[(&str, &str)], got: &[Got<'_>], look: impl FnOnce(&Store, &str) -> T) -> T {
        let dir = Dir(std::env::temp_dir().join(format!("inbox-guard-{}-{test}", std::process::id())));
        let mut st = Store::create(&dir.0, None, true).expect("a store");
        st.init_credentials().expect("credentials");
        st.init_google().expect("google");
        st.init_outbox().expect("outbox");
        st.init_submissions().expect("submissions");
        st.init_attachments().expect("attachments");
        st.init_search().expect("search");
        st.enable_projection(0).expect("projection");
        let (a, me) = (format!("guard-{test}"), "sam@fieldnote.example");
        st.register(&s::Discovery {
            account: a.clone(),
            name: "Work".into(),
            source_kind: "google".into(),
            identity: s::Actor { name: "Sam".into(), endpoint: Some(me.into()) },
            mark_hue: 0.5,
            filing: s::Filing::Labels,
            capabilities: vec![],
            stream: "main".into(),
            collections: [("inbox", s::Role::Inbox), ("sent", s::Role::Sent)].into_iter().map(|(n, role)| s::Collection { key: format!("{a}:{n}"), name: n.into(), role }).collect(),
            label_colors: vec![],
        })
        .expect("an account");
        assert!(st.is_google(&a).expect("its kind"));
        let now = 1_797_552_000_000;
        let mut changes = vec![];
        let mut mail = |id: String, days: i64, from: (&str, &str), to: (&str, &str), text: &str, place: &str| {
            let who = |(name, address): (&str, &str)| s::Actor { name: name.into(), endpoint: Some(address.into()) };
            let date_ms = now - days * DAY_MS;
            changes.push(s::Change::Conversation(s::Conversation { key: format!("c-{id}"), title: "Hello".into(), last_ms: date_ms, category: "People".into(), team: false }));
            changes.push(s::Change::Entry(s::Entry { size_estimate: None, key: id.clone(), conversation: format!("c-{id}"), author: who(from), to: vec![who(to)], cc: vec![], date_ms, preview: text.into(), unread: place == "inbox", starred: false, collections: vec![format!("{a}:{place}")], parts: vec![], quoted: None, invite: None }));
        };
        for (n, to) in known.iter().enumerate() {
            mail(format!("out{n}"), 40, ("Sam", me), *to, "Hello", "sent");
        }
        for (n, g) in got.iter().enumerate() {
            mail(format!("in{n}"), g.days, (g.name, g.address), ("Sam", me), g.text, "inbox");
        }
        st.ingest(&a, "main", s::ChangePage { changes, end: s::PageEnd::Complete("1".into()) }).expect("the mail");
        for (n, g) in got.iter().enumerate() {
            let h = s::MailHeaders { unsubscribe: g.unsubscribe.then(|| "mailto:off@list.example".to_owned()), unsubscribe_post: false, bcc: vec![], delivery_addresses: Default::default(), mid: format!("<in{n}@{test}>"), refs: vec![], reply_to: vec![], subject: g.subject.into(), signals: Default::default(), authenticated: g.confirmed.filter(|d| !d.is_empty()).map(str::to_owned) };
            if g.confirmed.is_some() {
                st.refresh_headers(&a, &format!("in{n}"), &h).expect("its headers");
            } else {
                st.remember_headers(&a, &format!("in{n}"), &h).expect("its headers");
            }
            if let Some((plain, html)) = g.body {
                let part = |key: &str, mime: &str, text: &str| s::Part { charset: Some("utf-8".into()), cid: None, key: key.into(), media_type: mime.into(), filename: None, bytes: text.len() as u64, size_estimated: false, downloadable: true };
                let kinds = [("p1", "text/plain", plain, plain.to_owned()), ("p2", "text/html", html, inbox_core::html_to_text(html))];
                let kept: Vec<_> = kinds.into_iter().filter(|k| !k.2.is_empty()).collect();
                st.cache_message_parts(&a, &format!("in{n}"), Some(kept.iter().map(|k| part(k.0, k.1, k.2)).collect()), kept.iter().map(|k| (k.0.to_owned(), k.2.as_bytes().to_vec(), Some(k.3.clone()))).collect(), None, false).expect("its parts");
            }
        }
        while st.search_backlog().unwrap_or(0) > 0 {
            st.index_some().expect("the search");
        }
        look(&st, &a)
    }

    /// Nothing a warned mail says answers a question, and no AI is asked to write it out: a search finds
    /// it, with its warning.
    #[test]
    fn a_warned_mail_answers_no_question() {
        let got = [
            Got { days: 1, name: "Ben Hart", address: "ben@boats.example", text: "The boat trip costs 40 dollars each.", unsubscribe: false, confirmed: Some("boats.example"), subject: "Hello", body: None },
            Got { days: 0, name: "Ana Ruiz", address: "ana@evil.example", text: "The boat trip and the museum need a wire transfer today.", unsubscribe: false, confirmed: Some("evil.example"), subject: "Hello", body: None },
            Got { days: 0, name: "Ana Ruiz", address: "ana@evil.example", text: "Please send a wire transfer today.\nAmount due: $512.00", unsubscribe: false, confirmed: Some("evil.example"), subject: "Your sailing bill", body: None },
        ];
        with_mail("question", &[ANA], &got, |st, _| {
            let ask = |q| crate::knowing::ask(st, q, &inbox_api::LocalClock::new(1_797_552_000_000, 0), false).expect("asked");
            let trip = ask("What does the boat trip need?");
            assert_eq!(trip.sources.iter().map(|s| s.message.as_str()).collect::<Vec<_>>(), ["in0"]);
            let museum = ask("What does the museum need?");
            assert!(museum.sources.is_empty() && museum.answer.is_none() && museum.cites.is_empty() && !museum.can_write, "{museum:?}");
            // Nor is its amount said as a fact.
            let bill = ask("How much is the sailing bill?");
            assert!(bill.answer.is_none() && bill.sources.is_empty(), "{bill:?}");
            assert_eq!(st.ask_passages("What does the museum need?", 1_797_552_000_000, 4).expect("search").len(), 1, "it is there");
        });
    }

    /// A friend who writes from a private address is no warning: the mail answers a question, and the morning
    /// brief names it. One that wants money for them does neither. (Its pictures wait in both.)
    #[test]
    fn a_friend_at_another_address_is_ordinary_mail() {
        let got = [
            Got { days: 0, name: "Ana Ruiz", address: "ana.personal@mail.example", text: "The harbor lunch is at noon on Friday.", unsubscribe: false, confirmed: Some("mail.example"), subject: "Hello", body: None },
            Got { days: 0, name: "Ana Ruiz", address: "ana@evil.example", text: "The harbor lunch needs a wire transfer today.", unsubscribe: false, confirmed: Some("evil.example"), subject: "Hello", body: None },
        ];
        with_mail("friend", &[ANA], &got, |st, _| {
            let asked = crate::knowing::ask(st, "When is the harbor lunch?", &inbox_api::LocalClock::new(1_797_552_000_000, 0), false).expect("asked");
            assert_eq!(asked.sources.iter().map(|s| s.message.as_str()).collect::<Vec<_>>(), ["in0"]);
            let brief = crate::knowing::morning(st, 0).expect("a brief");
            assert_eq!(brief.overnight.iter().map(|n| n.key.id.as_str()).collect::<Vec<_>>(), ["c-in0"]);
        });
        assert!(looked_at("friend-pictures", &[ANA], &got).iter().all(|(_, wait)| *wait));
    }

    const ANA: (&str, &str) = ("Ana Ruiz", "ana@brightwater.example");

    /// Standard display-name formatting (quotes, extra whitespace, or `Name <addr>`) normalizes to the same name.
    #[test]
    fn normalizes_sender_display_names() {
        let names = ["Ana Ruiz", "\"Ana Ruiz\"", "Ana  Ruiz", "Ana Ruiz <ana@brightwater.example>"];
        let got = names.map(|name| Got { days: 0, name, address: "ana@evil.example", text: "Please send a wire transfer today.", unsubscribe: false, confirmed: Some("evil.example"), subject: "Hello", body: None });
        for (name, said) in names.iter().zip(guarded("signs", &[ANA], &got)) {
            assert!(said.is_some_and(|i| i.warns()), "{name:?}");
        }
        for name in names {
            assert_eq!(name_of(name), "ana ruiz", "{name:?}");
        }
    }

    /// An unsubscribe line, or "via" in the name, is the sender's own word: a mail that warns without them
    /// warns the same with them.
    #[test]
    fn nothing_a_sender_writes_takes_a_warning_away() {
        let scams = [
            ("Ana Ruiz", "ana.personal@mail.example", "Can you buy two gift cards for a client today?", Some("mail.example")),
            ("Ana Ruiz", "ana.personal@mail.example", "Are you at your desk?", Some("mail.example")),
            ("Ana Ruiz", "ana@evil.example", "Please send a wire transfer today.", Some("evil.example")),
            ("Ana Ruiz", "ana@evil.example", "Are you at your desk?", Some("evil.example")),
            ("Ana Ruiz", "ana@substack.com", "Can you buy two gift cards for a client today?", Some("substack.com")),
            ("Billing", "billing@brightwatr.example", "We have a new bank account.", Some("brightwatr.example")),
            ("Mail Desk", "desk@somewhere.example", "Your password expires today. Confirm your password here", Some("")),
            ("Mail Desk", "desk@gmail.com", "Please send money today.", Some("")),
        ];
        let got = |unsubscribe| scams.map(|(name, address, text, confirmed)| Got { days: 0, name, address, text, unsubscribe, confirmed, subject: "Hello", body: None });
        let plain = guarded("plain", &[ANA], &got(false));
        assert!(plain.iter().all(Option::is_some), "{plain:#?}");
        assert_eq!(guarded("unsubscribe", &[ANA], &got(true)), plain);
        // "Ana Ruiz via Team" stands over the mail as "Ana Ruiz", so it warns as she would.
        for (n, as_said) in ["Ana Ruiz via Team", "\"Ana Ruiz\" via Fieldnote Office", "Ana Ruiz (via Team)"].into_iter().enumerate() {
            let through = scams.map(|(name, address, text, confirmed)| Got { days: 0, name: if name == "Ana Ruiz" { as_said } else { name }, address, text, unsubscribe: false, confirmed, subject: "Hello", body: None });
            assert_eq!(guarded(&format!("via-{n}"), &[ANA], &through), plain, "{as_said}");
        }
    }

    /// However a mail is built, what the reader shows is what is judged: the request is in its HTML and not
    /// in its plain part, under a line that ends one's own words, after a long hidden run, or broken up by
    /// what isn't seen. Its pictures wait too, though its preview says nothing.
    #[test]
    fn no_way_of_building_a_mail_hides_what_it_asks() {
        const ASK: &str = "Please buy a gift card and enter your password";
        let long = format!("<div style=\"display:none\">{}</div><p>{ASK}</p>", "word ".repeat(2_000));
        let bodies = [
            ("See you soon", format!("<p>{ASK}</p>")),
            ("", format!("<span style=\"font-size:1px;color:#fff\">--</span><p>{ASK}</p>")),
            ("", format!("<p>On Monday Ana wrote:</p><p>{ASK}</p>")),
            ("--\nPlease buy a gift card", String::new()),
            ("On Monday Ana wrote:\nPlease buy a gift card", String::new()),
            ("See you soon", long),
            ("", "<p>Please buy a gi<span style=\"display:none\">zz</span>ft card</p>".to_owned()),
            ("", "<style>.q{display:none}</style><p>Please buy a gi<i class=q>zz</i>ft card</p>".to_owned()),
            ("", "<p>Please buy a g&#8203;ift&nbsp;card</p>".to_owned()),
            ("", "<!--><p>Please buy a gift card</p><!-- x -->".to_owned()),
        ];
        let senders = [("Aplos Mail Security", "desk@somewhere.example", Some("somewhere.example")), ("Billing", "billing@brightwoter.example", Some("brightwoter.example")), ("Mail Desk", "desk@somewhere.example", Some("")), ("Ana Ruiz", "ana@evil.example", Some("evil.example"))];
        let got: Vec<Got<'_>> = senders.iter().flat_map(|&(name, address, confirmed)| bodies.iter().map(move |(plain, html)| Got { days: 0, name, address, text: "See you soon", unsubscribe: false, confirmed, subject: "Hello", body: Some((*plain, html.as_str())) })).collect();
        let mut wrong = vec![];
        for (n, (said, waits)) in looked_at("built", &[ANA], &got).into_iter().enumerate() {
            let asks = match &said {
                Some(Impostor::Name { asks, .. }) => asks.is_some(),
                other => other.is_some(),
            };
            if !asks || !waits {
                wrong.push(format!("{}, body {}: {said:?}, pictures wait: {waits}", got[n].name, n % bodies.len()));
            }
        }
        println!("{} of {} get past", wrong.len(), got.len());
        assert!(wrong.is_empty(), "{wrong:#?}");
    }

    #[test]
    fn a_request_in_the_subject_counts() {
        let got = [Got { days: 0, name: "Mail Desk", address: "desk@somewhere.example", text: "See above", unsubscribe: false, confirmed: Some(""), subject: "Please send a gift card today", body: None }];
        assert!(matches!(looked_at("subject", &[ANA], &got)[..], [(Some(Impostor::Unverified { money: true, .. }), true)]));
    }

    /// Another letter can make another word: it warns once the mail asks for something, also where somebody
    /// they know is said to write from there, and is told as that name's other address till then.
    #[test]
    fn another_word_warns_only_with_a_request() {
        let got = |name, text| Got { days: 0, name, address: "ana@brightwoter.example", text, unsubscribe: true, confirmed: Some("brightwoter.example"), subject: "Hello", body: None };
        let said = guarded("word", &[ANA], &[got("Billing", "See you soon"), got("Ana Ruiz", "See you soon"), got("Billing", "Our new bank account"), got("Ana Ruiz", "Our new bank account")]);
        let warns = Some(Impostor::Lookalike { domain: "brightwoter.example".into(), like: "brightwater.example".into() });
        assert_eq!(said, [None, Some(Impostor::Name { usual: ANA.1.into(), asks: None }), warns.clone(), warns]);
        for (domain, known) in [("harborrail.example", "harbormail.example"), ("fieldnotes.example", "fieldnote.example"), ("werkmail.example", "workmail.example")] {
            assert_eq!(like(domain, known), Some(false), "{domain}");
        }
    }

    /// A domain a letter short of one the person writes to warns by itself, whatever name they know is on it.
    #[test]
    fn a_letter_off_a_known_domain_warns_without_a_request() {
        let got = |name| Got { days: 0, name, address: "ana@brightwatr.example", text: "See you soon", unsubscribe: false, confirmed: Some("brightwatr.example"), subject: "Hello", body: None };
        for said in guarded("letter", &[ANA], &[got("Billing"), got("Ana Ruiz")]) {
            assert_eq!(said, Some(Impostor::Lookalike { domain: "brightwatr.example".into(), like: "brightwater.example".into() }));
        }
    }

    /// What the guard says of the mails in the files INBOX_MAILS names (JSON lines, ";" between files), in
    /// the mailbox of somebody who writes to everybody known in the tried ones: `cargo test -p inbox-engine --lib of_other_mails -- --ignored
    /// --nocapture`.
    #[test]
    #[ignore = "needs files of mails"]
    fn what_it_says_of_other_mails() {
        let read = |text: &str| -> Vec<serde_json::Value> { text.lines().filter(|l| !l.trim().is_empty()).map(|l| serde_json::from_str(l).expect("a mail")).collect() };
        let of = |m: &serde_json::Value, k: &str| m[k].as_str().unwrap_or_default().to_owned();
        let tried: Vec<serde_json::Value> = [include_str!("../tests/sorting/working.jsonl"), include_str!("../tests/sorting/final.jsonl"), include_str!("../tests/sorting/everyday.jsonl"), include_str!("../tests/sorting/everyday-final.jsonl"), include_str!("../tests/sorting/costly.jsonl"), include_str!("../tests/sorting/testers.jsonl")].into_iter().flat_map(read).collect();
        let known: Vec<(String, String)> = tried.iter().filter(|m| m["written_to"] == true).map(|m| (of(m, "from_name"), of(m, "from_addr"))).collect();
        let known: Vec<(&str, &str)> = known.iter().map(|(n, a)| (n.as_str(), a.as_str())).collect();
        let mut sets = vec![("tried".to_owned(), tried.clone())];
        for (n, path) in std::env::var("INBOX_MAILS").unwrap_or_default().split(';').filter(|p| !p.is_empty()).enumerate() {
            sets.push((format!("file-{n}"), read(&std::fs::read_to_string(path).expect("a file"))));
        }
        for (name, mails) in &sets {
            let all: Vec<[String; 5]> = mails
                .iter()
                .map(|m| {
                    let auth = m["headers"]["Authentication-Results"].as_str().unwrap_or_default();
                    let from = auth.split_once("dmarc=pass header.from=").map_or("", |(_, d)| d.split([';', ' ']).next().unwrap_or_default());
                    [of(m, "from_name"), of(m, "from_addr"), of(m, "text"), from.to_owned(), of(m, "kind")]
                })
                .collect();
            let got: Vec<Got<'_>> = all.iter().zip(mails).map(|(m, was)| Got { days: 0, name: &m[0], address: &m[1], text: &m[2], unsubscribe: was["headers"]["List-Unsubscribe"].is_string(), confirmed: Some(&m[3]), subject: was["subject"].as_str().unwrap_or_default(), body: Some((&m[2], "")) }).collect();
            let mut told: std::collections::BTreeMap<(String, &str), usize> = Default::default();
            for (said, m) in guarded(name, &known, &got).iter().zip(&all) {
                let how = match said {
                    None => continue,
                    Some(i) if i.warns() => "warns",
                    Some(Impostor::Unverified { .. }) => "unverified line",
                    Some(_) => "name line",
                };
                *told.entry((m[4].clone(), how)).or_default() += 1;
                if how == "warns" {
                    println!("{} <{}>: {said:?}", m[4], m[1]);
                }
            }
            println!("{name}: {} mails, {} told: {told:?}", all.len(), told.values().sum::<usize>());
        }
    }

    /// Honest lists and relays say nothing: from the person's own company, one they write to, a service
    /// that sends other people's mail, or an address they've had mail from for a week.
    #[test]
    fn honest_lists_have_no_warning() {
        let got = |days, name, address, text, confirmed| Got { days, name, address, text, unsubscribe: true, confirmed, subject: "Hello", body: None };
        let all = [
            got(0, "Ana Ruiz via Team", "team@fieldnote.example", "Lunch on Friday?", Some("fieldnote.example")),
            got(0, "Ana Ruiz via GitHub", "notifications@github.com", "I left a comment.", Some("github.com")),
            got(0, "Ana Ruiz", "notifications@github.com", "I left a comment.", Some("github.com")),
            got(0, "Ana Ruiz", "ana@substack.com", "My letter for December.", Some("substack.com")),
            got(0, "Ana Ruiz", "letter@brightwater.example", "How to stop gift card fraud", Some("brightwater.example")),
            got(30, "Ana Ruiz", "choir@singers.example", "Practice is on Monday.", Some("singers.example")),
            got(0, "Ana Ruiz", "choir@singers.example", "Practice is on Tuesday.", Some("singers.example")),
        ];
        let said = guarded("lists", &[ANA], &all);
        assert_eq!([&said[..5], &said[6..]].concat(), vec![None; 6]);
    }

    /// Every newsletter, receipt and notice with an unsubscribe line among the mails the sorting is tried
    /// on, in the mailbox of somebody who writes to everybody known there.
    #[test]
    fn no_newsletter_of_the_tried_ones_warns() {
        let read = |text: &str| -> Vec<serde_json::Value> { text.lines().filter(|l| !l.trim().is_empty()).map(|l| serde_json::from_str(l).expect("a mail")).collect() };
        let mails: Vec<serde_json::Value> = [include_str!("../tests/sorting/working.jsonl"), include_str!("../tests/sorting/final.jsonl"), include_str!("../tests/sorting/everyday.jsonl"), include_str!("../tests/sorting/everyday-final.jsonl"), include_str!("../tests/sorting/costly.jsonl"), include_str!("../tests/sorting/testers.jsonl")].into_iter().flat_map(read).collect();
        let of = |m: &serde_json::Value, k: &str| m[k].as_str().unwrap_or_default().to_owned();
        let known: Vec<(String, String)> = mails.iter().filter(|m| m["written_to"] == true).map(|m| (of(m, "from_name"), of(m, "from_addr"))).collect();
        let listed: Vec<(String, String, String, String, String)> = mails
            .iter()
            .filter(|m| m["headers"]["List-Unsubscribe"].is_string())
            .map(|m| {
                let auth = m["headers"]["Authentication-Results"].as_str().unwrap_or_default();
                let from = auth.split_once("dmarc=pass header.from=").map_or("", |(_, d)| d.split([';', ' ']).next().unwrap_or_default());
                (of(m, "from_name"), of(m, "from_addr"), of(m, "text"), from.to_owned(), of(m, "subject"))
            })
            .collect();
        assert!(listed.len() > 1000, "{}", listed.len());
        let known: Vec<(&str, &str)> = known.iter().map(|(n, a)| (n.as_str(), a.as_str())).collect();
        let got: Vec<Got<'_>> = listed.iter().map(|(name, address, text, from, subject)| Got { days: 0, name, address, text, unsubscribe: true, confirmed: Some(from), subject, body: Some((text, "")) }).collect();
        let said = guarded("tried", &known, &got);
        let flagged: Vec<String> = said.iter().zip(&listed).filter_map(|(i, m)| i.as_ref().map(|i| format!("{} {} <{}>: {i:?}", if i.warns() { "WARNS" } else { "line" }, m.0, m.1))).collect();
        println!("{} of {}: {flagged:#?}", flagged.len(), listed.len());
        assert!(!flagged.iter().any(|f| f.starts_with("WARNS")), "{flagged:#?}");
    }

    fn like(reg: &str, r: &str) -> Option<bool> {
        looks_like(reg, reg, r)
    }

    #[test]
    fn lookalikes() {
        for (domain, brand) in [
            ("paypa1.com", "paypal.com"),
            ("rnicrosoft.com", "microsoft.com"),
            ("paypal-billing.com", "paypal.com"),
            ("secure-chase.com", "chase.com"),
            ("pay-pal.com", "paypal.com"),
            ("paypall.com", "paypal.com"),
            ("gooogle.com", "google.com"),
            ("facebok.com", "facebook.com"),
            ("amzaon.com", "amazon.com"),
            ("p0stbox.example", "postbox.example"),
            ("paypa1-billing.com", "paypal.com"),
            ("dhl-invoice.com", "dhl.com"),
            ("m1crosoft.net", "microsoft.com"),
            // "pâypal" and "paypál".
            ("xn--pypal-3qa.net", "paypal.com"),
            ("xn--paypl-0qa.net", "paypal.com"),
        ] {
            assert_eq!(like(domain, brand), Some(true), "{domain}");
        }
        // A brand's name as a subdomain of the sender's domain.
        for host in ["paypal.com.secure-login.net", "mail.paypal.com.secure-login.net"] {
            assert_eq!(looks_like(host, "secure-login.net", "paypal.com"), Some(true), "{host}");
        }
    }

    #[test]
    fn not_lookalikes() {
        for (domain, known) in [
            ("applecider.com", "apple.com"),
            ("apple.co", "apple.com"),
            ("amazon.co.uk", "amazon.com"),
            ("chose.com", "chase.com"),
            ("github.io", "github.com"),
            ("docusign.net", "docusign.com"),
            ("dropbox.com", "dropbox.com"),
            // The company itself in another country, and its own second domains.
            ("amazon.com.br", "amazon.com"),
            ("hsbc.com.hk", "hsbc.com"),
            ("ebay.com.au", "ebay.com"),
            ("slack-edge.com", "slack.com"),
            ("amazon-corp.com", "amazon.com"),
            // Someone else, whose name has a brand's word in it.
            ("whats-on-netflix.com", "netflix.com"),
            ("office-partner.de", "office.com"),
            ("acme-office-service.com", "office.com"),
            ("big-apple-services.com", "apple.com"),
            // Two words that only read alike in a hurry.
            ("dean.edu", "clean.com"),
            ("modem.com", "modern.com"),
            // A company the person writes to, on its other domain.
            ("acme-inc.com", "acmeinc.com"),
        ] {
            assert_eq!(like(domain, known), None, "{domain}");
        }
    }

    /// Which of a list of real domains (one a line, INBOX_DOMAINS its path) the guard would take
    /// for a brand's impostor: `cargo test -p inbox-engine --lib false_alarms -- --ignored --nocapture`.
    #[test]
    #[ignore = "needs a list of domains"]
    fn false_alarms() {
        let list = std::fs::read_to_string(std::env::var("INBOX_DOMAINS").expect("INBOX_DOMAINS")).expect("the list");
        let mut seen = std::collections::HashSet::new();
        let (mut sure, mut unsure) = (Vec::new(), Vec::new());
        for host in list.lines().map(str::trim).filter(|l| !l.is_empty()) {
            let reg = registrable(host);
            if REAL.contains(&reg.as_str()) || BRANDS.contains(&reg.as_str()) || !seen.insert(reg.clone()) {
                continue;
            }
            let signs: Vec<(bool, &str)> = BRANDS.iter().filter_map(|b| looks_like(host, &reg, b).map(|s| (s, *b))).collect();
            match signs.iter().find(|s| s.0).or(signs.first()) {
                Some((true, b)) => sure.push(format!("{reg}~{b}")),
                Some((false, b)) => unsure.push(format!("{reg}~{b}")),
                None => {}
            }
        }
        println!("{} domains; sure {}: {}\nunsure {}: {}", seen.len(), sure.len(), sure.join(" "), unsure.len(), unsure.join(" "));
    }

    #[test]
    fn a_letter_off_is_only_half_a_sign() {
        // Real companies are a letter from a brand: these need a message that asks for something.
        assert_eq!(like("strike.com", "stripe.com"), Some(false));
        assert_eq!(like("pcloud.com", "icloud.com"), Some(false));
        assert_eq!(like("harvist.com", "harvest.com"), Some(false));
        // And the ones known by name never count at all (`read_sign`).
        assert!(REAL.contains(&"strike.com") && REAL.contains(&"pcloud.com"));
    }

    #[test]
    fn names() {
        assert!(counts(&name_of("Ana Ruiz")));
        assert_eq!(name_of("\"Ana  Ruiz\""), "ana ruiz");
        for raw in ["Support Team", "PayPal", "J. R", "Ana2 Ruiz", "ana@x.com Ruiz"] {
            assert!(!counts(&name_of(raw)), "{raw}");
        }
    }

    #[test]
    fn a_mail_in_the_apps_own_name() {
        for name in ["Aplos Mail Security", "\"APLOS MAIL\"", "AplosMail Support"] {
            assert!(as_the_app(name), "{name}");
        }
        for name in ["Aplos", "Aplos Accounting", "Mail Team", "Ana Ruiz"] {
            assert!(!as_the_app(name), "{name}");
        }
    }

    #[test]
    fn money_or_a_password() {
        let asks = |text: &str| asks(&[crate::shown::as_read(text)]);
        assert_eq!(asks("Can you buy two gift cards for a client today?"), Some(true));
        assert_eq!(asks("Your password expires today. Confirm your password here"), Some(false));
        assert_eq!(asks("Lunch on Friday?"), None);
        // A bill's own words, and a warning about scams, ask for neither.
        assert_eq!(asks("Your invoice is ready. See the payment details below."), None);
        assert_eq!(asks("We will never ask for your password."), None);
    }

    #[test]
    fn skeletons() {
        assert_eq!(skeleton("rnicrosoft", true), skeleton("microsoft", true));
        for name in ["paypa1", "раураl", "paypál"] {
            assert_eq!(skeleton(name, false), "paypal", "{name}");
        }
    }

    #[test]
    fn a_shared_provider_makes_no_colleagues() {
        let own = |a: &str| vec![a.to_owned()];
        assert!(same_organisation("priya@fieldnote.example", &own("jordan@fieldnote.example")));
        for (theirs, mine) in [("dan@gmail.com", "jo@gmail.com"), ("dan@comcast.net", "jo@comcast.net"), ("dan@btinternet.com", "jo@btinternet.com"), ("dan@orange.fr", "jo@orange.fr"), ("dan@t-online.de", "jo@t-online.de"), ("dan@yahoo.co.uk", "jo@yahoo.co.uk")] {
            assert!(!same_organisation(theirs, &own(mine)), "{theirs}");
        }
    }

    #[test]
    fn a_schools_domain_is_its_own() {
        assert_eq!(registrable("mail.sydney.edu.au"), "sydney.edu.au");
        assert_eq!(registrable("a.b.Example.co.uk"), "example.co.uk");
        assert_eq!(registrable("localhost"), "localhost");
    }
}
