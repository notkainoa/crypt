//! Smart cards: the one fact that matters in a message, read on this Mac from its subject, its
//! text and its HTML (schema.org JSON-LD where the sender included it, else plain rules over the
//! words): a sign-in code, a package on its way, a flight, a booking, or what a receipt or an
//! invoice comes to. The reader shows it as one quiet block over the message (`parts::glance`),
//! and the list marks the row.
//!
//! Everything here is the sender's text, read as data: nothing in it is followed or run, every
//! string kept is short and of a narrow form (digits, codes, airport letters, an amount), a name
//! is cleaned and capped, and a link is offered only on https to the sender's own domain (or one
//! Inbox builds itself for a carrier it knows). Rare and right beats often: when a rule isn't
//! sure, there's no card.

use std::ops::Range;

pub use inbox_api::{
    format_date_only_utc, format_hero_wall, format_hero_wall_iso, format_hero_wall_then,
    hero_wall_clock,
};
use inbox_store::markup::json;
use serde_json::{Map, Value};

/// What a message is read from.
#[derive(Clone, Copy, Debug, Default)]
pub struct Source<'a> {
    /// The subject as the message gave it.
    pub subject: &'a str,
    /// The sender's address ("updates@parcelpath.example"), when it has one.
    pub from: Option<&'a str>,
    /// The message's text as the reader has it (HTML mail's text derived from its HTML), or
    /// only its preview (the list's start of it) when that's all there is.
    pub text: &'a str,
    /// The sender's raw HTML when it's here: read only for JSON-LD blocks and link targets.
    pub html: Option<&'a str>,
    /// The registrable domain that authenticated the message, when its server said.
    pub authenticated: Option<&'a str>,
    /// When the message was sent (ms since the Unix epoch): a date written without its year
    /// takes the year that puts it nearest after this.
    pub date_ms: i64,
}

/// A time as the sender wrote it: the wall clock at the place it happens (a flight leaves at
/// 9:30 at its airport), encoded as if that wall clock were UTC, so the reader formats it with
/// a zero-offset clock and shows exactly the time written. `date_only`: no time of day given.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Wall {
    pub ms: i64,
    pub date_only: bool,
}

/// The one fact a message carries, at most one per message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Glance {
    Code(Code),
    Package(Package),
    Flight(Flight),
    Booking(Booking),
    Total(Total),
}

/// A one-time sign-in or verification code.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Code {
    /// The code to type, separators taken out ("482913", "K7Q2MX").
    pub code: String,
}

/// Where a package is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    /// Ordered or a label made, not with the carrier yet.
    Preparing,
    /// With the carrier, on its way.
    Shipped,
    OutForDelivery,
    Delivered,
    /// A delivery problem: a failed attempt, held, returned, an exception.
    Problem,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Package {
    pub stage: Option<Stage>,
    /// The carrier's name as Inbox knows it ("UPS", "FedEx", "USPS", "DHL", "Royal Mail") or as
    /// the JSON-LD names it (cleaned, at most 40 characters).
    pub carrier: Option<String>,
    /// The tracking number, as written without spaces (8 to 34 letters and digits, at least 6
    /// digits).
    pub number: Option<String>,
    /// Where to follow it: https only (the module's link rules).
    pub link: Option<String>,
    /// The latest expected arrival (JSON-LD `expectedArrivalUntil`).
    pub arrives: Option<Wall>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Flight {
    /// The airline's code and the flight's number, one space between: "UA 1234".
    pub number: String,
    /// The airline's name (cleaned, at most 40 characters), when given.
    pub airline: Option<String>,
    /// Three-letter airport codes, upper case.
    pub from: Option<String>,
    pub to: Option<String>,
    pub departs: Option<Wall>,
    pub arrives: Option<Wall>,
    /// The booking reference (letters and digits, 5 to 12).
    pub confirmation: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BookingKind {
    Event,
    Restaurant,
    Hotel,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Booking {
    pub kind: BookingKind,
    /// The event's, restaurant's or hotel's name (cleaned, at most 80 characters).
    pub name: Option<String>,
    /// The start (a hotel's check-in) and end (check-out).
    pub starts: Option<Wall>,
    pub ends: Option<Wall>,
    /// The place's name or address (cleaned, at most 80 characters).
    pub place: Option<String>,
    pub confirmation: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TotalKind {
    /// A purchase confirmed or paid: a receipt, an order confirmation, a payment received.
    Receipt,
    /// Money asked for: an invoice, a bill, a statement with a balance due.
    Invoice,
    Refund,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Total {
    pub kind: TotalKind,
    /// The amount as it reads: a currency sign or code and the number as written ("$42.18",
    /// "£1,204.00", "€12,50", "42.18 USD"); JSON-LD's number and currency put in that form
    /// ("USD" 42.18 -> "$42.18", "EUR" -> "€", "GBP" -> "£", "JPY" -> "¥", others "42.18 CHF").
    pub amount: String,
    /// An invoice's due date.
    pub due: Option<Wall>,
    /// The order or invoice number (letters, digits and '-', 3 to 24 characters, a leading '#'
    /// taken off).
    pub reference: Option<String>,
}

impl From<Wall> for inbox_api::HeroWall {
    fn from(w: Wall) -> Self {
        Self { ms: w.ms, date_only: w.date_only }
    }
}

impl From<Stage> for inbox_api::HeroPackageStage {
    fn from(s: Stage) -> Self {
        match s {
            Stage::Preparing => Self::Preparing,
            Stage::Shipped => Self::Shipped,
            Stage::OutForDelivery => Self::OutForDelivery,
            Stage::Delivered => Self::Delivered,
            Stage::Problem => Self::Problem,
        }
    }
}

impl From<BookingKind> for inbox_api::HeroBookingKind {
    fn from(k: BookingKind) -> Self {
        match k {
            BookingKind::Hotel => Self::Hotel,
            BookingKind::Restaurant => Self::Restaurant,
            BookingKind::Event => Self::Event,
        }
    }
}

impl From<TotalKind> for inbox_api::HeroTotalKind {
    fn from(k: TotalKind) -> Self {
        match k {
            TotalKind::Receipt => Self::Receipt,
            TotalKind::Invoice => Self::Invoice,
            TotalKind::Refund => Self::Refund,
        }
    }
}

impl From<Glance> for inbox_api::HeroFact {
    fn from(g: Glance) -> Self {
        match g {
            Glance::Code(c) => Self::Code { code: c.code, for_what: None, link: None },
            Glance::Package(p) => Self::Package {
                stage: p.stage.map(Into::into).unwrap_or(inbox_api::HeroPackageStage::Shipped),
                carrier: p.carrier,
                item: None,
                number: p.number,
                arrives: p.arrives.map(Into::into),
                link: p.link,
            },
            Glance::Flight(f) => Self::Flight {
                number: f.number,
                airline: f.airline,
                from: f.from.unwrap_or_default(),
                to: f.to.unwrap_or_default(),
                departs: f.departs.map(Into::into),
                arrives: f.arrives.map(Into::into),
                confirmation: f.confirmation,
                link: None,
            },
            Glance::Booking(b) => Self::Booking {
                kind: b.kind.into(),
                name: b.name.unwrap_or_default(),
                starts: b.starts.map(Into::into),
                ends: b.ends.map(Into::into),
                place: b.place,
                confirmation: b.confirmation,
                link: None,
            },
            Glance::Total(t) => Self::Total {
                kind: t.kind.into(),
                amount: t.amount,
                due: t.due.map(Into::into),
                reference: t.reference,
                link: None,
            },
        }
    }
}

/// Whether `s.authenticated` matches `s.from`'s registrable domain (Gmail's schema.org rule:
/// invisible JSON-LD markup is only trusted when the sender domain is authenticated).
pub fn sender_authenticated(s: &Source<'_>) -> bool {
    let (Some(from), Some(auth)) = (s.from, s.authenticated) else {
        return false;
    };
    let from_reg = registrable(domain_of(from));
    let auth_reg = registrable(auth);
    !from_reg.is_empty() && from_reg == auth_reg
}

/// Engine-side triage read: returns `(Glance, from_json_ld)` while tightening JSON-LD trust so
/// schema.org JSON-LD blocks (flights, bookings, orders, parcels) are accepted ONLY when the
/// sender's domain is authenticated (`sender_authenticated(s)`). Text-based extraction still
/// runs over visible text and sender-owned links.
pub fn read_for_triage(s: &Source<'_>) -> Option<(Glance, bool)> {
    unbroken(|| facts_for_triage(s))
}

fn facts_for_triage(s: &Source<'_>) -> Option<(Glance, bool)> {
    let ld = if sender_authenticated(s) {
        json_ld(s)
    } else {
        Ld::default()
    };
    if let Some(flight) = ld.flight {
        return Some((Glance::Flight(flight), true));
    }
    if let Some(booking) = ld.booking {
        return Some((Glance::Booking(booking), true));
    }
    if let Some(code) = code_of(s) {
        return Some((Glance::Code(Code { code }), false));
    }
    // A parcel whose state nothing says isn't told as one: a row could only guess "Shipped".
    let told = |p: &Package| p.stage.is_some() || p.arrives.is_some();
    if let Some(package) = ld.package.filter(told) {
        return Some((Glance::Package(package), true));
    }
    if let Some(total) = ld.total {
        return (total.kind != TotalKind::Invoice || !super::owed::is_cancelled(s.subject, &own_words(s))).then_some((Glance::Total(total), true));
    }
    if let Some(package) = text_package(s, &ld.tracks).filter(told) {
        return Some((Glance::Package(package), false));
    }
    text_total(s).map(|t| (Glance::Total(t), false))
}

/// The card over a message: its one fact (`read_for_triage`), where the app may say it unasked. Not
/// everything that can be read is for saying: `known` is whether the person has written to the sender
/// or had their mail before. Receipts and a search read on; this is what stands over the mail.
pub fn card(s: &Source<'_>, known: bool) -> Option<(Glance, bool)> {
    read_for_triage(s).filter(|(g, _)| may_say(s, g, known))
}

/// Whether a fact may stand over its mail in large type.
///
/// - Nothing over a mail about something hard (`inbox_core::tender`), an urn on its way or a night
///   in intensive care, but the code somebody just asked for to sign in.
/// - No bill that is paid by itself (AutoPay): it would have somebody pay it again.
/// - No amount from somebody the person never dealt with who isn't shown to be who they say, or on
///   mail that has them ring a number to undo a charge: it makes an invented bill look real.
pub fn may_say(s: &Source<'_>, g: &Glance, known: bool) -> bool {
    let low = cut(s.text, TEXT_MAX).to_ascii_lowercase();
    let hard = || inbox_core::tender::tender([s.subject, cut(s.text, TEXT_MAX)]);
    match g {
        Glance::Code(_) => {
            let asked = ["sign in", "sign-in", "signing in", "log in", "login", "logging in", "verification", "one-time", "one time", "passcode", "security code"];
            asked.iter().any(|w| low.contains(w) || s.subject.to_ascii_lowercase().contains(w)) || !hard()
        }
        Glance::Total(t) => (known || sender_authenticated(s)) && !undone_by_phone(&low) && !(t.kind == TotalKind::Invoice && super::owed::pays_itself(s.text)) && !hard(),
        _ => !hard(),
    }
}

/// What the app keeps quiet about a mail, everywhere: on the card, the row, in the short sentence and
/// the summary.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Hush {
    pub amount: bool,
    pub date: bool,
}

/// What is not to be said of a mail, whatever can be read in it. `posing`: it
/// has a warning over it, as mail from somebody it isn't. Not said to be who they are by anybody, a
/// sender gets no card and no Pay button, and a sentence may still repeat what their mail asks for.
pub fn hush(s: &Source<'_>, posing: bool) -> Hush {
    let text = cut(s.text, TEXT_MAX);
    let low = text.to_ascii_lowercase();
    let all = posing || undone_by_phone(&low) || inbox_core::tender::tender([s.subject, text]);
    Hush { amount: all || super::owed::pays_itself(text), date: all }
}

/// Mail that says a charge was made and has the reader ring a number if it wasn't them: how an
/// invented bill works.
pub fn undone_by_phone(low: &str) -> bool {
    const DENY: &[&str] = &[
        "did not authorize", "didn't authorize", "did not authorise", "didn't authorise", "not authorized by you", "did not make this", "didn't make this", "did not place this", "didn't place this", "did not order", "didn't order", "did not request this", "didn't request this", "do not recognize this", "don't recognize this", "do not recognise this", "don't recognise this", "claim refund", "claim a refund", "cancel this order",
        "cancel the order", "cancel your subscription", "dispute this charge",
    ];
    let low = low.replace('\u{2019}', "'");
    DENY.iter().flat_map(|w| low.match_indices(w)).any(|(at, _)| {
        let near = &low[bound(&low, at.saturating_sub(200))..bound(&low, (at + 300).min(low.len()))];
        ["call", "phone", "dial", "ring", "toll-free", "toll free", "helpline"].iter().any(|w| has_word(near, w)) && phone_in(near)
    })
}

/// Whether a telephone number is written here: seven digits or more in one run, with its signs.
fn phone_in(s: &str) -> bool {
    s.split(|c: char| !(c.is_ascii_digit() || is_blank(c) || matches!(c, '-' | '.' | '(' | ')' | '+'))).any(|run| run.chars().filter(char::is_ascii_digit).count() >= 7)
}

/// The message's one fact, or None. Priority when several are found: a marked-up flight or
/// booking (a reservation the sender marked up wins over a code-looking confirmation), then a
/// code, then a marked-up package or total, then a package or total read from the words.
pub fn read(s: &Source<'_>) -> Option<Glance> {
    unbroken(|| facts(s))
}

fn facts(s: &Source<'_>) -> Option<Glance> {
    let ld = json_ld(s);
    if let Some(flight) = ld.flight {
        return Some(Glance::Flight(flight));
    }
    if let Some(booking) = ld.booking {
        return Some(Glance::Booking(booking));
    }
    if let Some(code) = code_of(s) {
        return Some(Glance::Code(Code { code }));
    }
    if let Some(package) = ld.package {
        return Some(Glance::Package(package));
    }
    if let Some(total) = ld.total {
        return (total.kind != TotalKind::Invoice || !super::owed::is_cancelled(s.subject, &own_words(s))).then_some(Glance::Total(total));
    }
    if let Some(package) = text_package(s, &ld.tracks) {
        return Some(Glance::Package(package));
    }
    text_total(s).map(Glance::Total)
}

/// The code to copy of what the first words show of one: the whole of it, as all of the mail has it, or
/// none. It only completes or drops what the subject and the preview give: a number further down can be
/// anything ("the code ... now starts on line 1482"). Completed is only one that the preview's end cuts;
/// one that goes on behind it stands there whole.
pub(crate) fn completed(subject: &str, preview: &str, text: &str, html: Option<&str>) -> Option<String> {
    unbroken(|| complete(subject, preview, text, html))
}

fn complete(subject: &str, preview: &str, text: &str, html: Option<&str>) -> Option<String> {
    let start = Source { subject, from: None, text: preview, html: None, authenticated: None, date_ms: 0 };
    let code = Code { code: plain_code(subject, preview)? };
    if !may_say(&start, &Glance::Code(code.clone()), true) {
        return None;
    }
    let cut = {
        let mut end = preview.trim_end().chars().rev();
        code.code.chars().rev().all(|c| end.by_ref().find(|e| !(is_blank(*e) || *e == '-')) == Some(c)) && preview.trim_end().ends_with(char::is_alphanumeric)
    };
    // As it is; or on one line, as the preview has it ("Your code to sign in is:", the code, and the next
    // sentence are three in the mail). There two lines' numbers would grow into one: "4829" over "2026".
    let lines: Vec<String> = text.lines().map(|l| l.split_whitespace().collect::<Vec<_>>().join(" ")).filter(|l| !l.is_empty()).collect();
    let on_a_line = |code: &String| lines.iter().any(|l| l.chars().filter(char::is_ascii_alphanumeric).collect::<String>().contains(code.as_str()));
    let whole = copyable(subject, text, html).or_else(|| copyable(subject, &lines.join(", "), html)).or_else(|| copyable(subject, &lines.join(" "), html).filter(on_a_line))?;
    (whole == code.code || cut && whole.starts_with(&code.code)).then_some(whole)
}

/// The code of a mail whose words are all here, where it may be offered.
pub(crate) fn code_to_copy(subject: &str, text: &str, html: Option<&str>) -> Option<String> {
    unbroken(|| copyable(subject, text, html))
}

fn copyable(subject: &str, text: &str, html: Option<&str>) -> Option<String> {
    let s = Source { subject, from: None, text, html, authenticated: None, date_ms: 0 };
    let code = Code { code: code_of(&s)? };
    may_say(&s, &Glance::Code(code.clone()), true).then_some(code.code)
}

/// The code of a whole mail. The sender writes both its parts: what only the HTML calls a device code is one.
fn code_of(s: &Source<'_>) -> Option<String> {
    let for_a_device = || s.html.is_some_and(|h| inbox_core::signin::asks_for_device_code(s.subject, &inbox_core::html_to_text(cut(h, HTML_MAX))));
    plain_code(s.subject, s.text).filter(|_| !for_a_device())
}

/// A sign-in code alone, from a subject and a text (or a list row's preview): the same rule
/// `read` uses for `Glance::Code`. Only one the mail itself calls a code, and only where nothing else
/// in it could be the one: a wrong code with Copy beside it is worse than none. Never a device code.
pub fn code(subject: &str, text: &str) -> Option<String> {
    unbroken(|| plain_code(subject, text))
}

fn plain_code(subject: &str, text: &str) -> Option<String> {
    if inbox_core::signin::asks_for_device_code(subject, text) { None } else { written_code(subject, text) }
}

/// Every email is read here, in the engine's own thread, and again after each start: one that can't be
/// read has nothing to show, and the engine goes on. The tests read without it, so that a fault shows.
fn unbroken<T>(read: impl FnOnce() -> Option<T>) -> Option<T> {
    inbox_core::caught::caught(read).flatten()
}

/// A space within a line, of whatever width: a plain one, one that doesn't break the line, a wide one.
fn is_blank(c: char) -> bool {
    c.is_whitespace() && !c.is_control() && !matches!(c, '\u{2028}' | '\u{2029}')
}

/// A code of whatever kind: for saying what a mail was, not for offering it.
pub(crate) fn written_code(subject: &str, text: &str) -> Option<String> {
    let subj = subject.to_ascii_lowercase();
    if is_reply_or_forward_subject(&subj) || VETO.iter().any(|word| has_word(&subj, word)) {
        return None;
    }
    // "Confirmation code" is a sign-in code only where the subject itself is about a code.
    let confirmation = has_word(&subj, "code");
    let text = &cut(text, TEXT_MAX).replace("\r\n", "\n");
    if text.lines().any(|l| l.trim_start().starts_with('>')) {
        return None;
    }
    let low = text.to_ascii_lowercase();
    const DEAD_CODE: &[&str] = &[
        "was used", "already used", "already been used", "no longer valid", "no longer work",
        "no longer be used", "cannot be used", "can't be used", "can’t be used",
    ];
    if DEAD_CODE.iter().any(|w| low.contains(w) || subj.contains(w)) || has_word(&subj, "expired") || has_word(&low, "expired") {
        return None;
    }
    // Unconditional non-login codes (even if the mail also mentions signing in).
    const NEVER_SIGNIN_CODE: &[&str] = &[
        "backup code", "backup codes", "recovery code", "recovery codes", "backup recovery code",
        "wi-fi", "wifi", "garage code", "building access code", "with the driver", "delivery driver",
        "join the class", "join class",
    ];
    if NEVER_SIGNIN_CODE.iter().any(|w| has_word(&subj, w) || has_word(&low, w))
        || has_currency_offer(&subj)
        || has_currency_offer(&low)
    {
        return None;
    }
    let mut found = codes_in(subject, &subj, confirmation);
    found.extend(codes_in(text, &low, confirmation));
    // Those that stand right after the word for a code count before one merely near it.
    // For a meeting or a locker: needed on its day, where a sign-in code is over in minutes.
    if elsewhere(&subj) || elsewhere(&low) {
        let signs = |t: &str| ["sign in", "sign-in", "signing in", "log in", "log-in", "login", "logging in", "verification", "verify", "authentication"].iter().any(|w| has_word(t, w));
        if !signs(&subj) && !signs(&low) {
            return None;
        }
    }
    let near = !found.iter().any(|f| f.right_after);
    let mut one: Option<String> = None;
    for f in found.into_iter().filter(|f| near || f.right_after) {
        match &one {
            Some(o) if *o != f.code => return None,
            _ => one = Some(f.code),
        }
    }
    // "WOOLLY25", with 25% off, or "Use code 482910 at checkout for 15% off": a shop's, to spend, not to sign in with.
    const DISCOUNT_CUES: &[&str] = &[
        "% off", "discount", "at checkout", "during checkout", "in your cart", "off your", "off one", "off any", "free shipping", "first order", "next order", "full-price", "storewide", "sitewide",
    ];
    let has_discount = DISCOUNT_CUES.iter().any(|w| low.contains(w) || subj.contains(w));
    let has_checkout = low.contains("checkout") || subj.contains("checkout");
    one.filter(|c| !has_discount && !(c.contains(|c: char| c.is_ascii_alphabetic()) && has_checkout) && !has_alternative_code(text, &low, c))
}

/// Whether the text offers a different code as an alternative ("or enter 918274", "482913 or 918274", "482913 / 918274").
fn has_alternative_code(orig: &str, low: &str, code: &str) -> bool {
    const CUES: &[&str] = &["or enter ", "or use ", "or type ", "or try "];
    for cue in CUES {
        let mut from = 0;
        while let Some(rel) = low[from..].find(cue) {
            let at = from + rel;
            let after = at + cue.len();
            from = after;
            if !word_at(low, at, cue.len() - 1) {
                continue;
            }
            let start = after + orig[after..].bytes().take_while(|b| *b == b' ' || *b == b'\t').count();
            if let Some((s, end, other)) = token_at(orig, start, false)
                && code_ok(orig, low, s, end)
                && other != code
            {
                return true;
            }
        }
    }
    let low_code = code.to_ascii_lowercase();
    let mut from = 0;
    while let Some(rel) = low[from..].find(&low_code) {
        let at = from + rel;
        let after = at + low_code.len();
        from = after;
        let rest = low[after..].trim_start_matches(is_blank);
        if let Some(tail) = rest.strip_prefix('/').or_else(|| rest.strip_prefix("or ")) {
            let start = low.len() - tail.trim_start_matches(is_blank).len();
            if let Some((s, end, other)) = token_at(orig, start, false)
                && code_ok(orig, low, s, end)
                && other != code
            {
                return true;
            }
        }
    }
    // Numbered/labeled competing codes like "Code 2: 918274" or "Code #2 = 918274" reject a
    // different primary code without ever producing a positive match on their own.
    let mut from = 0;
    while let Some(rel) = low[from..].find("code") {
        let at = from + rel;
        let after = at + 4;
        from = after;
        if !word_at(low, at, 4) {
            continue;
        }
        let rest = low[after..].trim_start_matches(is_blank);
        let rest = rest.strip_prefix('#').unwrap_or(rest);
        let mut chars = rest.chars();
        if chars.next().is_some_and(|c| c.is_ascii_alphanumeric()) {
            let after_tag = chars.as_str().trim_start_matches(is_blank);
            if after_tag.starts_with([':', '=']) {
                let start = low.len() - after_tag.len() + 1;
                let line_end = orig[start..].find('\n').map_or(orig.len(), |i| start + i);
                if let Some((_, other)) = scan(orig, low, start..line_end)
                    && other != code
                {
                    return true;
                }
            }
        }
    }
    false
}

/// Whether a lower-cased subject is a reply, forward, or quoted subject.
fn is_reply_or_forward_subject(subj: &str) -> bool {
    let mut s = subj.trim_start();
    loop {
        if s.starts_with('>') {
            return true;
        }
        if let Some((inside, rest)) = s.strip_prefix('[').and_then(|r| r.split_once(']'))
            .or_else(|| s.strip_prefix('(').and_then(|r| r.split_once(')')))
        {
            if is_reply_or_forward_subject(inside) {
                return true;
            }
            s = rest.trim_start();
            continue;
        }
        break;
    }
    let word_end = s.find(|c: char| !c.is_ascii_alphabetic()).unwrap_or(s.len());
    let word = &s[..word_end];
    if !matches!(word, "re" | "fwd" | "fw" | "aw" | "sv" | "tr" | "rv") {
        return false;
    }
    let mut rest = &s[word_end..];
    if let Some((_, after)) = rest.strip_prefix(['[', '(']).and_then(|r| r.split_once([']', ')'])) {
        rest = after;
    }
    rest.trim_start().starts_with([':', '：'])
}

/// Whether a lower-cased text mentions a currency-off promo or credit ("$20 off", "$25 credit", "$20 on us").
fn has_currency_offer(low: &str) -> bool {
    for (at, ch) in low.char_indices() {
        if !matches!(ch, '$' | '€' | '£') {
            continue;
        }
        let after = &low[at + ch.len_utf8()..];
        let digits = after.bytes().take_while(|b| b.is_ascii_digit() || matches!(b, b'.' | b',')).count();
        if digits == 0 {
            continue;
        }
        let tail = after[digits..].trim_start();
        if ["off", "credit", "on us", "bonus"].iter().any(|w| tail.starts_with(w) && tail[w.len()..].chars().next().is_none_or(|c| !c.is_ascii_alphanumeric())) {
            return true;
        }
    }
    false
}

/// Whether the mail is about joining a meeting, or fetching something from a locker or a door.
fn elsewhere(low: &str) -> bool {
    ["meeting id", "join the meeting", "join meeting", "scheduled meeting", "locker", "parcel locker", "pick-up code", "pickup code", "collect by", "door code", "gate code", "keypad", "gift card"].iter().any(|w| has_word(low, w))
}

/// A code found in a mail, and whether it stands right after the word for one ("Your code is 482913").
struct Found {
    code: String,
    right_after: bool,
}

/// The part of a domain someone registers: "mail.paypal.co.uk" -> "paypal.co.uk", lower case.
pub fn registrable(domain: &str) -> String {
    if let Some(reg) = inbox_domain::registrable(domain) {
        return reg;
    }
    let labels: Vec<&str> = domain.trim_end_matches('.').split('.').filter(|l| !l.is_empty()).collect();
    let n = labels.len();
    let two_level = n >= 3 && matches!(labels[n - 2], "co" | "com" | "org" | "net" | "ac" | "gov" | "ne" | "or") && labels[n - 1].len() == 2;
    let keep = if two_level { 3 } else { 2 };
    labels[n.saturating_sub(keep)..].join(".").to_ascii_lowercase()
}

/// How much of a message is read: the text and HTML kept, the JSON-LD blocks taken, their size,
/// and how deep and wide the JSON is walked.
pub(crate) const TEXT_MAX: usize = inbox_store::body::TEXT_READ;
const HTML_MAX: usize = inbox_store::body::HTML_READ;
const BLOCK_MAX: usize = 64 * 1024;
const BLOCKS: usize = 8;
const DEPTH: usize = 10;
const ENTRIES: usize = 64;
/// How much text after a code's phrase, and before it, is looked in.
const AFTER: usize = 80;
const BEFORE: usize = 40;

/// The subject words that say the mail is about something else: a booking, an order, a ticket.
const VETO: &[&str] = &["booking", "reservation", "itinerary", "receipt", "invoice", "order", "ticket", "flight", "trip", "stay", "statement", "delivery", "backup", "recovery", "garage", "gym", "reward", "rewards", "bonus", "newsletter", "digest", "unsubscribe", "webinar"];
/// The discount words that make what follows a promo, not a sign-in code.
const PROMO: &[&str] = &["promo", "discount", "coupon", "gift", "referral", "reward", "rewards", "bonus", "offer", "voucher", "sale", "save", "use"];
/// Phrases a sign-in code is written after. Each must keep "code" or "password" in it: the engine's list prefilter (inbox-engine list.rs, CODE_WORDS) reads no other words before it asks for the guard.
const PHRASES: &[&str] = &[
    "verification code",
    "verify code",
    "security code",
    "sign-in code",
    "sign in code",
    "signin code",
    "login code",
    "log-in code",
    "log in code",
    "one-time code",
    "one time code",
    "one-time passcode",
    "one-time password",
    "passcode",
    "authentication code",
    "authorization code",
    "2fa code",
    "two-factor code",
    "access code",
    "your code",
    "the code",
    "code is",
    "code:",
    "enter this code",
];
/// The words a package has to be about for a stage to count.
const GATE: &[&str] = &["order", "package", "parcel", "shipment", "delivery", "item", "items", "purchase"];
/// A package's stage, the strongest reading first: a problem, a delivery, today, on its way, or
/// not with the carrier yet.
const STAGES: &[(&[&str], Stage)] = &[
    (&["delivery exception", "delivery attempt", "attempted delivery", "couldn't deliver", "could not deliver", "unable to deliver", "delivery failed", "returned to sender", "could not be delivered", "couldn't be delivered", "cannot be delivered", "can't be delivered", "not be delivered", "failed delivery", "missed delivery", "missed your delivery", "tried to deliver", "nobody was home", "no one was home", "nobody was in", "sorry we missed you"], Stage::Problem),
    (&["was delivered", "has been delivered", "have been delivered", "been delivered", "has delivered", "was left", "has arrived", "have arrived"], Stage::Delivered),
    (&["out for delivery", "arriving today", "arrives today", "will arrive today"], Stage::OutForDelivery),
    (&["has shipped", "have shipped", "shipped:", "is on its way", "are on their way", "on the way", "in transit", "has been dispatched", "has been shipped"], Stage::Shipped),
    (&["label created", "preparing your order", "preparing to ship"], Stage::Preparing),
];
/// What a tracking number is written after.
const ASKS: &[&str] = &["tracking number", "tracking no", "tracking #", "tracking id", "tracking code", "tracking:"];
/// The carriers Inbox knows, and the domains that are theirs.
const CARRIERS: &[(&str, &[&str])] = &[("UPS", &["ups.com"]), ("FedEx", &["fedex.com"]), ("USPS", &["usps.com"]), ("DHL", &["dhl.com", "dhl.de"]), ("Royal Mail", &["royalmail.com"])];
/// The total phrases, the strongest first: a group is used when it has an amount at all.
const TOTALS: &[&[&str]] = &[
    &["grand total"],
    &["order total", "total charged", "total paid", "amount paid", "amount charged", "you paid", "total due", "amount due", "balance due", "new balance", "payment of", "refund of", "refunded"],
    &["total"],
];
/// The currency signs a money token is written with, the longest first, and the codes.
const SIGNS: &[&str] = &["US$", "CA$", "A$", "C$", "$", "€", "£", "¥", "₹"];
const CODES: &[&str] = &["USD", "EUR", "GBP", "CAD", "AUD", "JPY", "CHF", "INR"];
/// The months as a date is written with them: full name, then the abbreviation.
const MONTHS: &[(&str, &str)] = &[
    ("january", "jan"),
    ("february", "feb"),
    ("march", "mar"),
    ("april", "apr"),
    ("may", "may"),
    ("june", "jun"),
    ("july", "jul"),
    ("august", "aug"),
    ("september", "sep"),
    ("october", "oct"),
    ("november", "nov"),
    ("december", "dec"),
];

/// At most this much of s, cut on a character boundary.
fn cut(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut end = max;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

/// At most this position, moved back to a character boundary.
fn bound(s: &str, at: usize) -> usize {
    let mut at = at.min(s.len());
    while at > 0 && !s.is_char_boundary(at) {
        at -= 1;
    }
    at
}

/// A name or a place as it can be shown: control and direction characters dropped, whitespace
/// collapsed, trimmed, at most max characters.
fn clean(s: &str, max: usize) -> Option<String> {
    let mut out = String::new();
    let mut chars = 0;
    for c in s.chars() {
        if c.is_control() || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{200e}' | '\u{200f}' | '\u{061c}' | '\u{feff}') {
            continue;
        }
        if c.is_whitespace() {
            if chars > 0 && !out.ends_with(' ') {
                out.push(' ');
            }
            continue;
        }
        if chars == max {
            break;
        }
        out.push(c);
        chars += 1;
    }
    let trimmed = out.trim_end();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

/// Whether needle, at, is a word in hay (both as written).
pub(super) fn word_at(hay: &str, at: usize, len: usize) -> bool {
    let before = hay[..at].chars().next_back().is_none_or(|c| !c.is_ascii_alphanumeric());
    let after = hay[at + len..].chars().next().is_none_or(|c| !c.is_ascii_alphanumeric());
    before && after
}

/// Whether a lower-cased hay holds needle (which is lower case) as a word.
fn has_word(hay: &str, needle: &str) -> bool {
    let mut from = 0;
    while let Some(at) = hay[from..].find(needle) {
        let at = from + at;
        if word_at(hay, at, needle.len()) {
            return true;
        }
        from = at + needle.len().max(1);
    }
    false
}

/// The subject, a newline, and the start of the text: where a package's words are read.
fn head(subject: &str, text: &str) -> String {
    let mut out = String::with_capacity(subject.len() + 601);
    out.push_str(subject);
    out.push('\n');
    out.push_str(cut(text, 600));
    out
}

/// The sign-in codes in orig, its lower-cased copy low (the same offsets) held for matching.
fn codes_in(orig: &str, low: &str, confirmation: bool) -> Vec<Found> {
    let mut out = Vec::new();
    for (start, end) in phrase_hits(low, confirmation) {
        if promo_before(low, start) || bank_before(low, start) || place_before(low, start) {
            continue;
        }
        let stop = low[end..].find("\n\n").map_or(low.len(), |i| end + i);
        let after = end..bound(orig, (end + AFTER).min(stop));
        if unreadable_after(orig, after.clone()) {
            continue;
        }
        if let Some((at, code)) = scan(orig, low, after) {
            out.push(Found { code, right_after: leads_to(&low[end..at]) });
            continue;
        }
        // "Here's your code:", an empty line, and the code on a line of its own.
        if let Some(code) = alone_below(orig, low, stop) {
            out.push(Found { code, right_after: true });
            continue;
        }
        let line = low[..start].rfind('\n').map_or(0, |i| i + 1);
        let from = bound(orig, start.saturating_sub(BEFORE)).max(line);
        if let Some(code) = scan_last(orig, low, from..start) {
            out.push(Found { code, right_after: false });
        }
    }
    out
}

/// Whether the words between the word for a code and a number say the number is it: none, "is", or a
/// colon at their end, in the one sentence ("OTP to log in to the portal is 027713").
fn leads_to(between: &str) -> bool {
    let mut said = between.trim_end();
    // Marks and tags around the number itself.
    loop {
        let cut = said.trim_end_matches(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '*' | '-' | '\u{2013}' | '\u{2014}'));
        let cut = if cut.ends_with('>') { cut.rfind('<').map_or(cut, |i| &cut[..i]) } else { cut };
        if cut.len() == said.len() {
            break;
        }
        said = cut;
    }
    if said.contains(". ") || said.contains(".\n") {
        return false;
    }
    said.is_empty() || said.ends_with(':') || said.split_whitespace().next_back().is_some_and(|w| matches!(w, "is" | "ist" | "lautet" | "es" | "est"))
}

/// The code on the next line with anything on it below a place, where that line has nothing else.
fn alone_below(orig: &str, low: &str, from: usize) -> Option<String> {
    let rest = &orig[from..];
    let at = from + rest.find(|c: char| !c.is_whitespace())?;
    let line = orig[at..].lines().next()?.trim_end();
    let (start, end, code) = token_at(orig, at, true)?;
    (end == at + line.len() && code_ok(orig, low, start, end)).then_some(code)
}

/// Whether what the mail gives as its code, right after the word on the same line, is one this can't
/// read ("Card code: CKGF-88TL-QM20-4VXE"): the next number along, a PIN, isn't it.
fn unreadable_after(orig: &str, range: Range<usize>) -> bool {
    let line = orig[range].split('\n').next().unwrap_or("");
    let Some(value) = line.trim_start().strip_prefix(':').or_else(|| line.trim_start().strip_prefix("is ")).map(str::trim_start) else { return false };
    let word = value.split_whitespace().next().unwrap_or("");
    word.contains(|c: char| c.is_ascii_digit()) && word.contains(|c: char| c.is_ascii_uppercase()) && token_at(value, 0, true).is_none_or(|(_, end, _)| !stands(value, 0, end))
}

/// What a number is when the word before it says so: a case's, an order's, an account's, never a code.
#[rustfmt::skip]
const NUMBERED: &[&str] = &[
    "case", "order", "account", "acct", "claim", "ref", "reference", "booking", "reservation", "invoice", "ticket", "policy", "customer", "member", "membership", "patient", "claimant", "id", "no", "nr", "number", "phone", "call", "tel", "telephone", "fax", "ext", "extension", "room", "flat", "unit", "suite", "locker", "door", "card", "pin", "zip", "postcode",
    "tracking", "parcel", "serial", "meeting", "old", "previous", "zaaknummer", "aktenzeichen", "kundennummer", "bestellnummer",
];

/// Whether the number at a place is named as something else, or is one to ring.
fn named_otherwise(low: &str, start: usize) -> bool {
    let word = last_word(&low[..start]);
    let before = low[..word].trim_end_matches(|c: char| !c.is_ascii_alphanumeric());
    let last = before.rsplit(|c: char| !c.is_ascii_alphanumeric()).next().unwrap_or("");
    let sentence = low[..start].rfind(['\n', '.', '!', '?', ';']).map_or(0, |i| i + 1);
    NUMBERED.contains(&last) || ["call", "phone", "ring", "dial", "tel", "telephone", "fax"].iter().any(|w| has_word(&low[sentence..start], w))
}

/// Where a code phrase is written in low, in the order it's written.
fn phrase_hits(low: &str, confirmation: bool) -> Vec<(usize, usize)> {
    let mut hits = Vec::new();
    let mut phrases: Vec<&str> = PHRASES.to_vec();
    if confirmation {
        phrases.push("confirmation code");
    }
    for phrase in phrases {
        let mut from = 0;
        while let Some(at) = low[from..].find(phrase) {
            let at = from + at;
            hits.push((at, at + phrase.len()));
            from = at + phrase.len();
        }
    }
    let mut from = 0;
    while let Some(at) = low[from..].find("otp") {
        let at = from + at;
        if word_at(low, at, 3) {
            hits.push((at, at + 3));
        }
        from = at + 3;
    }
    hits.sort_unstable();
    hits.dedup();
    hits
}

/// Whether it's a bank's own code ("Sort code: 20-45-18"): the number by it is an account's. A bank
/// sends sign-in codes too ("Your First Union Bank code: 482913"), so its name before the word says
/// so only with an account's number near.
fn bank_before(low: &str, at: usize) -> bool {
    let before = low[..at].trim_end();
    let ends = |all: &[&str]| all.iter().any(|w| before.ends_with(w) && word_at(low, before.len() - w.len(), w.len()));
    ends(&["sort", "swift", "bic", "routing"]) || ends(&["bank", "branch"]) && account_near(low, at)
}

/// Whether it opens a door or a locker ("Your pick-up code is 9031"): kept for the day it's needed,
/// where a sign-in code is over in minutes.
fn place_before(low: &str, at: usize) -> bool {
    let before = low[..at].trim_end();
    ["pick-up", "pickup", "pick up", "collection", "locker", "parcel", "door", "gate", "entry", "entrance", "building", "garage", "gym", "wifi", "wi-fi", "backup", "recovery", "reward", "rewards", "bonus", "class", "classroom", "guest", "delivery", "key box", "lockbox", "alarm", "redemption", "ticket", "booking", "company", "card", "country", "area", "postal", "zip", "error", "product", "project", "cost", "dress", "qr", "bar", "tax", "vat", "source"].iter().any(|w| before.ends_with(w) && word_at(low, before.len() - w.len(), w.len()))
}

/// Whether an account's number is given within a few lines of a place in low: a word for one, and
/// five digits or more right after it.
fn account_near(low: &str, at: usize) -> bool {
    const NEAR: usize = 160;
    let near = &low[bound(low, at.saturating_sub(NEAR))..bound(low, (at + NEAR).min(low.len()))];
    ["account", "acct", "a/c", "iban", "konto"].iter().any(|w| {
        near.match_indices(w).any(|(i, _)| {
            let after = &near[i + w.len()..];
            let from = after.find(|c: char| c.is_ascii_digit()).filter(|n| *n <= 12);
            from.is_some_and(|n| after[n..].chars().take_while(|c| c.is_ascii_digit() || is_blank(*c) || *c == '-').filter(char::is_ascii_digit).count() >= 5)
        })
    })
}

/// Whether a discount word ends within 14 bytes before a phrase ("Promo code:", "Use code:").
fn promo_before(low: &str, at: usize) -> bool {
    let earliest = at.saturating_sub(14);
    PROMO.iter().any(|word| {
        let from = bound(low, at.saturating_sub(14 + word.len()));
        low[from..at].match_indices(word).any(|(p, _)| from + p + word.len() >= earliest && word_at(low, from + p, word.len()))
    })
}

/// Where the last word of `s` begins. A space can be more than one byte long: the one that doesn't break a
/// line, the wide one of Japanese mail.
fn last_word(s: &str) -> usize {
    s.char_indices().rev().find(|(_, c)| c.is_whitespace()).map_or(0, |(i, c)| i + c.len_utf8())
}

/// Whether a code stands alone: a code is a token of its own, not part of a longer word, a URL,
/// a phone number or a percentage.
fn code_ok(s: &str, low: &str, start: usize, end: usize) -> bool {
    if !stands(s, start, end) || promo_token(&s[start..end]) {
        return false;
    }
    if s[end..].trim_start_matches(is_blank).starts_with('%') {
        return false;
    }
    // Half of "4829-KTXW" or of "W3K9-4829". One to three capitals before digits are none ("G-482913").
    let dash = inbox_core::signin::is_dash;
    let part = |c: char| c.is_ascii_uppercase() || c.is_ascii_digit();
    // (After a long dash four and no more: "482913—Harbor will never ask for it" goes on in words.)
    let four = |rest: &str| rest.find(|c: char| !part(c)).unwrap_or(rest.len()) == 4 && !rest[4..].starts_with(char::is_alphanumeric);
    if s[end..].strip_prefix(dash).is_some_and(|rest| if s[end..].starts_with('-') { rest.starts_with(part) } else { four(rest) }) {
        return false;
    }
    if let Some(before) = s[..start].strip_suffix(dash) {
        let run = &before[before.trim_end_matches(part).len()..];
        if run.len() > 3 || run.contains(|c: char| c.is_ascii_digit()) || !run.is_empty() && !s[start..end].bytes().all(|c| c.is_ascii_digit()) {
            return false;
        }
    }
    let word = last_word(&s[..start]);
    if low[word..start].contains("http") {
        return false;
    }
    if digits_near(s, start, end) >= 9 || named_otherwise(low, start) {
        return false;
    }
    if end - start == 4 && s[start..end].bytes().all(|c| c.is_ascii_digit()) {
        let year = s[start..end].parse::<u16>().unwrap_or(0);
        if (1900..=2099).contains(&year) && month_near(low, start, end) {
            return false;
        }
    }
    true
}

/// Whether a candidate is a token of its own: no letter, digit or sign against it either side
/// (a sentence's closing '.' or ',' or ':' is fine when a space or the end follows).
fn stands(s: &str, start: usize, end: usize) -> bool {
    let bad = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | ',' | ':' | '/' | '=' | '?' | '&' | '$' | '€' | '£' | '%' | '+' | '#' | '@' | '_');
    if s[..start].chars().next_back().is_some_and(bad) {
        return false;
    }
    match s[end..].chars().next() {
        None => true,
        Some('.' | ',' | ':') => s[end..].chars().nth(1).is_none_or(char::is_whitespace),
        Some('-') => !s[end + 1..].chars().next().is_some_and(|c| c.is_ascii_digit()),
        Some(c) => !bad(c),
    }
}

/// Whether a token opens with a discount word: "SAVE20" is a promo, not a sign-in code.
fn promo_token(token: &str) -> bool {
    let lead: String = token.chars().take_while(|c| c.is_ascii_alphabetic()).collect();
    !lead.is_empty() && PROMO.contains(&lead.to_ascii_lowercase().as_str())
}

/// How many digits run on around a token, across the separators a phone number is written with.
fn digits_near(s: &str, start: usize, end: usize) -> usize {
    let runs = |c: &char| c.is_ascii_digit() || is_blank(*c) || matches!(c, '-' | '.' | '/' | '+' | '(' | ')');
    let digits = |c: &char| c.is_ascii_digit();
    let within = s[start..end].chars().filter(digits).count();
    within + s[..start].chars().rev().take_while(runs).filter(digits).count() + s[end..].chars().take_while(runs).filter(digits).count()
}

/// Whether a month name is written within 12 bytes of a number.
fn month_near(low: &str, start: usize, end: usize) -> bool {
    let window = &low[bound(low, start.saturating_sub(12))..bound(low, end + 12)];
    MONTHS.iter().any(|(full, abbr)| has_word(window, full) || has_word(window, abbr))
}

/// The first code in a range of orig, left to right.
fn scan(orig: &str, low: &str, range: Range<usize>) -> Option<(usize, String)> {
    let mut i = range.start;
    while i < range.end {
        if let Some((start, end, code)) = token_at(orig, i, true)
            && code_ok(orig, low, start, end)
        {
            return Some((start, code));
        }
        i += orig[i..].chars().next().map_or(1, char::len_utf8);
    }
    None
}

/// The last code in a range of orig, nearest the phrase it's written before.
fn scan_last(orig: &str, low: &str, range: Range<usize>) -> Option<String> {
    let mut found = None;
    let mut i = range.start;
    while i < range.end {
        if let Some((start, end, code)) = token_at(orig, i, false) {
            if code_ok(orig, low, start, end) {
                found = Some(code);
            }
            i = end.max(i + 1);
            continue;
        }
        i += orig[i..].chars().next().map_or(1, char::len_utf8);
    }
    found
}

/// The code written at a position: the bytes it covers, and the code with separators taken out.
/// mixed: a code of letters and digits ("K7Q2MX") is allowed, which only follows a phrase.
fn token_at(s: &str, at: usize, mixed: bool) -> Option<(usize, usize, String)> {
    let b = s.as_bytes();
    let c = *b.get(at)?;
    if c.is_ascii_digit() {
        return digits_at(s, at).map(|(end, code)| (at, end, code));
    }
    if !c.is_ascii_uppercase() {
        return None;
    }
    // One to three capitals and a '-' in front of the digits are dropped ("G-482913").
    let mut j = at;
    while j < b.len() && b[j].is_ascii_uppercase() && j - at < 3 {
        j += 1;
    }
    if b.get(j) == Some(&b'-')
        && b.get(j + 1).is_some_and(u8::is_ascii_digit)
        && let Some((end, code)) = digits_at(s, j + 1)
    {
        return Some((at, end, code));
    }
    if mixed {
        return mixed_at(s, at).map(|(end, code)| (at, end, code));
    }
    None
}

/// The digits of a code at a position: four to eight, or two groups of three or four with one
/// space or one '-' between ("482 913", "482-913"). Not a number in thousands ("250 000", "1 250 300"), but
/// for one that is said to be the code and stands alone ("Your code is 482 000.").
fn digits_at(s: &str, at: usize) -> Option<(usize, String)> {
    let b = s.as_bytes();
    let mut end = at;
    while end < b.len() && b[end].is_ascii_digit() {
        end += 1;
    }
    let run = end - at;
    if (3..=4).contains(&run)
        && let Some(sep) = s[end..].chars().next()
        && (is_blank(sep) || sep == '-')
    {
        let group = end + sep.len_utf8();
        let mut second = group;
        while second < b.len() && b[second].is_ascii_digit() {
            second += 1;
        }
        if (3..=4).contains(&(second - group)) {
            if is_blank(sep) && (&s[group..second] == "000" && !is_said_to_be_the_code(s, at, second) || (run, second - group) == (3, 3) && thousands_before(s, at)) {
                return None;
            }
            return Some((second, format!("{}{}", &s[at..end], &s[group..second])));
        }
    }
    ((4..=8).contains(&run)).then(|| (end, s[at..end].to_owned()))
}

/// Whether the words right before a number call it the code, and nothing it could count comes after it: "Your
/// login code is 482 000.", and not "The code now runs for 250 000 people".
fn is_said_to_be_the_code(s: &str, at: usize, end: usize) -> bool {
    let before = s[bound(s, at.saturating_sub(40))..at].to_ascii_lowercase();
    let before = before.trim_end_matches(|c: char| c.is_whitespace() || c == ':');
    let before = before.strip_suffix(" is").unwrap_or(before).trim_end();
    let named = ["code", "passcode", "password", "pin", "otp"].iter().any(|w| before.strip_suffix(w).is_some_and(|b| !b.ends_with(|c: char| c.is_alphanumeric())));
    let after = s[end..].trim_start_matches(is_blank);
    named && (after.is_empty() || after.starts_with(['.', ',', '!', '\n', '\r', '<', ')']))
}

/// Whether one to three digits stand a space before a place, as the first group of a long number does.
fn thousands_before(s: &str, at: usize) -> bool {
    let Some(before) = s[..at].strip_suffix(is_blank) else { return false };
    let rest = before.trim_end_matches(|c: char| c.is_ascii_digit());
    (1..=3).contains(&(before.len() - rest.len())) && !rest.ends_with(|c: char| c.is_alphanumeric() || matches!(c, '.' | ',' | ':' | '/' | '-'))
}

/// A code of capitals and digits at a position: five to eight, at least two digits and a letter.
fn mixed_at(s: &str, at: usize) -> Option<(usize, String)> {
    let b = s.as_bytes();
    let mut end = at;
    let mut digits = 0;
    let mut letters = 0;
    while end < b.len() && (b[end].is_ascii_uppercase() || b[end].is_ascii_digit()) {
        if b[end].is_ascii_digit() {
            digits += 1;
        } else {
            letters += 1;
        }
        end += 1;
    }
    let run = end - at;
    ((5..=8).contains(&run) && digits >= 2 && letters >= 1).then(|| (end, s[at..end].to_owned()))
}

/// A package read from the words: a stage, a tracking number, a carrier Inbox knows and a link.
fn text_package(s: &Source<'_>, tracks: &[String]) -> Option<Package> {
    let text = cut(s.text, TEXT_MAX);
    let head = head(s.subject, text);
    let low = head.to_ascii_lowercase();
    let subject_len = s.subject.len();
    let text_at = (subject_len + 1).min(low.len());
    let stage = stage_of(&low[..subject_len], &low[text_at..]);
    let stage = stage.filter(|_| GATE.iter().any(|word| has_word(&low, word)));
    let number = tracking_number(s.subject, text);
    if stage.is_none() && number.is_none() {
        return None;
    }
    let carrier = carrier(s, &head, number.as_deref(), None);
    let link = package_link(s, carrier.as_deref(), number.as_deref(), tracks, text);
    Some(Package { stage, carrier, number, link, arrives: None })
}

/// A package's stage: the subject first, then the text's start, a problem before a delivery
/// before "out for delivery" before "shipped" before "label created".
fn stage_of(subject: &str, text: &str) -> Option<Stage> {
    for (phrases, stage) in STAGES {
        if phrases.iter().any(|p| happened(subject, p) || happened(text, p)) {
            return Some(*stage);
        }
        // "Delivered:" counts only at the very start of the subject.
        if *stage == Stage::Delivered && subject.starts_with("delivered:") {
            return Some(Stage::Delivered);
        }
    }
    None
}

/// Whether a text says a thing has happened, not what would follow if it had ("you can cancel until
/// the parcel is out for delivery", "we'll write when it has shipped").
fn happened(low: &str, phrase: &str) -> bool {
    low.match_indices(phrase).any(|(at, _)| {
        let from = low[..at].rfind(['.', '!', '?', '\n', ';', ',']).map_or(0, |i| i + 1).max(bound(low, at.saturating_sub(48)));
        !["until", "once", "when", "before", "if", "unless", "after", "as soon as"].iter().any(|w| has_word(&low[from..at], w))
    })
}

/// The tracking number written after a tracking phrase, or a UPS number anywhere.
fn tracking_number(subject: &str, text: &str) -> Option<String> {
    for hay in [subject, text] {
        let low = hay.to_ascii_lowercase();
        for ask in ASKS {
            let mut from = 0;
            while let Some(at) = low[from..].find(ask) {
                let at = from + at;
                from = at + ask.len();
                if !phrase_at(&low, at, ask) {
                    continue;
                }
                let end = bound(hay, (at + ask.len() + 40).min(hay.len()));
                if let Some(number) = tracking_token_in(hay, at + ask.len(), end) {
                    return Some(number);
                }
            }
        }
        if let Some(number) = ups_number(hay) {
            return Some(number);
        }
    }
    None
}

/// Whether a phrase is written at a position: a word's left side, and its right side when it
/// ends in a letter or a digit ("tracking:" takes its number at once).
fn phrase_at(hay: &str, at: usize, phrase: &str) -> bool {
    if hay[..at].chars().next_back().is_some_and(|c| c.is_ascii_alphanumeric()) {
        return false;
    }
    match phrase.as_bytes().last() {
        Some(c) if c.is_ascii_alphanumeric() => hay[at + phrase.len()..].chars().next().is_none_or(|c| !c.is_ascii_alphanumeric()),
        _ => true,
    }
}

/// The first tracking number in a range: eight to 34 capitals and digits, six digits or more,
/// standing alone.
fn tracking_token_in(s: &str, from: usize, to: usize) -> Option<String> {
    let b = s.as_bytes();
    let mut i = from;
    while i < to {
        if b[i].is_ascii_uppercase() || b[i].is_ascii_digit() {
            let mut end = i;
            while end < b.len() && (b[end].is_ascii_uppercase() || b[end].is_ascii_digit()) {
                end += 1;
            }
            let token = &s[i..end];
            let digits = token.bytes().filter(u8::is_ascii_digit).count();
            if (8..=34).contains(&token.len()) && digits >= 6 && stands(s, i, end) {
                return Some(token.to_owned());
            }
            i = end;
            continue;
        }
        i += s[i..].chars().next().map_or(1, char::len_utf8);
    }
    None
}

/// A UPS number anywhere: "1Z" and sixteen more digits and capitals.
fn ups_number(s: &str) -> Option<String> {
    let mut from = 0;
    while let Some(at) = s[from..].find("1Z") {
        let at = from + at;
        from = at + 2;
        let end = at + 18;
        if end > s.len() || !s.is_char_boundary(end) {
            continue;
        }
        let token = &s[at..end];
        let rest = token.as_bytes().get(2..).is_some_and(|tail| tail.iter().all(|c| c.is_ascii_digit() || c.is_ascii_uppercase()));
        if rest && stands(s, at, end) {
            return Some(token.to_owned());
        }
    }
    None
}

/// The carrier a package is with: one the sender named, the sender's own, or one the head names.
fn carrier(s: &Source<'_>, head: &str, number: Option<&str>, named: Option<&str>) -> Option<String> {
    if let Some(name) = named.and_then(known_by_name) {
        return Some(name.to_owned());
    }
    if let Some(from) = s.from {
        let domain = registrable(domain_of(from));
        if let Some((name, _)) = CARRIERS.iter().find(|(_, domains)| domains.contains(&domain.as_str())) {
            return Some((*name).to_owned());
        }
    }
    if number.is_some_and(|n| n.starts_with("1Z")) {
        return Some("UPS".to_owned());
    }
    let low = head.to_ascii_lowercase();
    if let Some(name) = CARRIERS.iter().map(|(name, _)| *name).find(|name| named_in(head, &low, name)) {
        return Some(name.to_owned());
    }
    named.and_then(|name| clean(name, 40))
}

/// The carrier a sender's name for it means, if Inbox knows one.
fn known_by_name(name: &str) -> Option<&'static str> {
    let low = name.to_ascii_lowercase();
    CARRIERS.iter().map(|(carrier, _)| *carrier).find(|carrier| named_in(name, &low, carrier))
}

/// Whether a text names a carrier: UPS, USPS and DHL in capitals, as a courier writes itself,
/// FedEx and Royal Mail as words in any case.
fn named_in(orig: &str, low: &str, carrier: &str) -> bool {
    match carrier {
        "FedEx" => has_word(low, "fedex"),
        "Royal Mail" => has_word(low, "royal mail"),
        name => has_word(orig, name),
    }
}

/// The address without its local part: "updates@parcelpath.example" -> "parcelpath.example".
fn domain_of(from: &str) -> &str {
    from.rsplit_once('@').map_or(from, |(_, domain)| domain)
}

/// A package's link: the one Inbox builds for a carrier it knows, else the sender's own on its
/// own domain, from the markup, the HTML or the text.
fn package_link(s: &Source<'_>, carrier: Option<&str>, number: Option<&str>, markup: &[String], text: &str) -> Option<String> {
    if let (Some(carrier), Some(number)) = (carrier, number)
        && let Some(link) = carrier_link(carrier, number)
    {
        return Some(link);
    }
    for url in markup {
        if let Some(url) = link(url)
            && owns(s, &url)
        {
            return Some(url);
        }
    }
    if let Some(html) = s.html
        && let Some(url) = html_link(cut(html, HTML_MAX), s)
    {
        return Some(url);
    }
    text_link(s, text)
}

/// The tracking page Inbox builds for a carrier it knows: https, and the number in it.
fn carrier_link(carrier: &str, number: &str) -> Option<String> {
    let url = match carrier {
        "UPS" => format!("https://www.ups.com/track?tracknum={number}"),
        "FedEx" => format!("https://www.fedex.com/fedextrack/?trknbr={number}"),
        "USPS" => format!("https://tools.usps.com/go/TrackConfirmAction?tLabels={number}"),
        "DHL" => format!("https://www.dhl.com/global-en/home/tracking.html?tracking-id={number}"),
        "Royal Mail" => format!("https://www.royalmail.com/track-your-item#/tracking-results/{number}"),
        _ => return None,
    };
    Some(url)
}

/// Whether a link is on the sender's own domain, or the one that authenticated the message.
fn owns(s: &Source<'_>, url: &str) -> bool {
    let Some(host) = host(url) else { return false };
    let mine = registrable(host);
    if mine.is_empty() {
        return false;
    }
    s.from.is_some_and(|from| registrable(domain_of(from)) == mine) || s.authenticated.is_some_and(|domain| registrable(domain) == mine)
}

/// A link as it may be offered: https, at most 2048 bytes, no whitespace or control characters,
/// and a plain host name.
fn link(url: &str) -> Option<String> {
    if url.len() > 2048 || !url.get(..8).is_some_and(|scheme| scheme.eq_ignore_ascii_case("https://")) {
        return None;
    }
    if url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return None;
    }
    let host = host(url)?;
    if host.contains('@') || host.contains(':') || !host.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'.') {
        return None;
    }
    if !host.contains('.') || host.split('.').any(str::is_empty) {
        return None;
    }
    Some(url.to_owned())
}

/// A URL's host, without the ":443" the https port is sometimes written with.
fn host(url: &str) -> Option<&str> {
    let rest = url.get(8..)?;
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let host = &rest[..end];
    let host = host.strip_suffix(":443").unwrap_or(host);
    (!host.is_empty()).then_some(host)
}

/// A link in the HTML: an anchor whose href or text says "track", on the sender's own domain.
fn html_link(html: &str, s: &Source<'_>) -> Option<String> {
    let low = html.to_ascii_lowercase();
    let mut from = 0;
    while let Some(at) = low[from..].find("<a") {
        let at = from + at;
        from = at + 2;
        // "<a" is a tag, not the start of "<abbr".
        if low[at + 2..].chars().next().is_some_and(|c| !c.is_whitespace() && c != '>') {
            continue;
        }
        let Some(gt) = low[at..].find('>') else { break };
        let tag_end = at + gt;
        let Some(href) = attr(&html[at..tag_end], "href") else { continue };
        let href = decode(href);
        // An anchor's text is short; its close is looked for close by, not to the page's end.
        let text = &low[tag_end..bound(&low, tag_end + 256)];
        let text = match text.find("</a") {
            Some(close) => &text[..close],
            None => text,
        };
        if !href.to_ascii_lowercase().contains("track") && !text.contains("track") {
            continue;
        }
        if let Some(url) = link(&href)
            && owns(s, &url)
        {
            return Some(url);
        }
    }
    None
}

/// A link in the text: a word that starts https:// and says "track", on the sender's own domain.
fn text_link(s: &Source<'_>, text: &str) -> Option<String> {
    for word in text.split_whitespace() {
        let word = word.trim_end_matches(['.', ',', ';', ':', ')', '>']);
        let https = word.get(..8).is_some_and(|scheme| scheme.eq_ignore_ascii_case("https://"));
        if https
            && word.to_ascii_lowercase().contains("track")
            && let Some(url) = link(word)
            && owns(s, &url)
        {
            return Some(url);
        }
    }
    None
}

/// One attribute of an element's text, as written: tag is "<a href=...>", name is "href".
fn attr<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let b = tag.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i].is_ascii_whitespace() || matches!(b[i], b'<' | b'/' | b'>') {
            i += 1;
            continue;
        }
        let start = i;
        while i < b.len() && !b[i].is_ascii_whitespace() && !matches!(b[i], b'=' | b'>' | b'/') {
            i += 1;
        }
        let key = &tag[start..i];
        while i < b.len() && b[i].is_ascii_whitespace() {
            i += 1;
        }
        if b.get(i) != Some(&b'=') {
            continue;
        }
        i += 1;
        while i < b.len() && b[i].is_ascii_whitespace() {
            i += 1;
        }
        match b.get(i).copied().filter(|c| *c == b'"' || *c == b'\'') {
            Some(quote) => {
                let from = i + 1;
                let end = tag[from..].find(char::from(quote)).map_or(tag.len(), |p| from + p);
                if key.eq_ignore_ascii_case(name) {
                    return Some(&tag[from..end]);
                }
                i = (end + 1).min(tag.len());
            }
            None => {
                let from = i;
                while i < b.len() && !b[i].is_ascii_whitespace() && b[i] != b'>' {
                    i += 1;
                }
                if key.eq_ignore_ascii_case(name) {
                    return Some(&tag[from..i]);
                }
            }
        }
    }
    None
}

/// HTML character references a sender escaped a JSON-LD block with, decoded once.
fn decode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < s.len() {
        let rest = &s[i..];
        let hit = [("&quot;", '"'), ("&amp;", '&'), ("&lt;", '<'), ("&gt;", '>'), ("&#39;", '\''), ("&apos;", '\'')].into_iter().find(|(name, _)| rest.starts_with(name));
        match hit {
            Some((name, c)) => {
                out.push(c);
                i += name.len();
            }
            None => {
                let c = rest.chars().next().unwrap_or('&');
                out.push(c);
                i += c.len_utf8();
            }
        }
    }
    out
}

/// A mail's text up to the older mail under it.
pub fn before_quote(text: &str) -> &str {
    let mut at = 0;
    for line in text.split_inclusive('\n') {
        let low = line.trim().to_lowercase();
        let next = text[at + line.len()..].lines().next().unwrap_or_default().trim().to_lowercase();
        if low.starts_with("on ") && low.ends_with("wrote:")
            || ["schrieb:", "a écrit :", "a écrit\u{a0}:", "a écrit:", "escribió:", "schreef:", "ha scritto:"].iter().any(|w| low.ends_with(w))
            || low.starts_with("---------- forwarded message")
            || low.starts_with("-----original message-----")
            || low.starts_with("from: ") && (next.starts_with("sent: ") || next.starts_with("date: "))
        {
            return &text[..at];
        }
        at += line.len();
    }
    text
}

/// What a mail asks for itself: not what an older one, quoted under it, asked for then. (A forwarded
/// bill is a bill.)
fn own_words(s: &Source<'_>) -> String {
    let subject = s.subject.trim_start().to_ascii_lowercase();
    let own: String = if ["fwd:", "fw:"].iter().any(|p| subject.starts_with(p)) { String::new() } else { before_quote(s.text).split_inclusive('\n').filter(|l| !l.trim_start().starts_with('>')).collect() };
    if own.trim().is_empty() { cut(s.text, TEXT_MAX).to_owned() } else { cut(&own, TEXT_MAX).to_owned() }
}

/// What a receipt, an invoice or a refund comes to, read from the words.
fn text_total(s: &Source<'_>) -> Option<Total> {
    let kind = total_kind(s)?;
    let text = cut(s.text, TEXT_MAX);
    let low = text.to_ascii_lowercase();
    // One amount for the card, Pay and the row, or none: never the first with "total" by it.
    let amount = match kind {
        TotalKind::Invoice => super::owed::to_pay(s.subject, &own_words(s))?,
        TotalKind::Receipt => total_amount(text, &low, false).filter(|paid| !super::owed::asks_for_more(s.subject, text, paid))?,
        TotalKind::Refund => total_amount(text, &low, true)?,
    };
    let due = if kind == TotalKind::Invoice { due_date(s, &own_words(s)) } else { None };
    let head = head(s.subject, text);
    let reference = reference_in(s.subject, &s.subject.to_ascii_lowercase()).or_else(|| reference_in(&head, &head.to_ascii_lowercase()));
    Some(Total { kind, amount, due, reference })
}

/// What the mail is: a refund, an invoice, or a receipt, from the subject and the sender's name.
fn total_kind(s: &Source<'_>) -> Option<TotalKind> {
    let subject = s.subject.to_ascii_lowercase();
    let local = s.from.map(|from| from.split('@').next().unwrap_or_default().to_ascii_lowercase()).unwrap_or_default();
    if ["refund", "refunded"].iter().any(|word| has_word(&subject, word)) {
        return Some(TotalKind::Refund);
    }
    // What the mail says of itself comes before the name of the mailbox it was sent from: shops
    // confirm orders and send receipts from billing@ too.
    let settled = {
        let low = cut(s.text, TEXT_MAX).to_ascii_lowercase();
        let paid = ["payment received", "paid in full", "thank you for your payment", "thanks for your payment", "has been paid", "you paid", "total paid", "paid with", "paid by"].iter().any(|word| has_word(&low, word));
        paid && !["amount due", "balance due", "payment due", "total due", "please pay", "unpaid", "overdue"].iter().any(|word| has_word(&low, word))
    };
    let owes = ["payment due", "amount due", "balance due"].iter().any(|word| has_word(&subject, word));
    if !owes && ["receipt", "order confirmed", "payment received", "payment confirmation", "you paid", "paid"].iter().any(|word| has_word(&subject, word)) {
        return Some(TotalKind::Receipt);
    }
    if !owes && has_word(&subject, "order") && has_word(&subject, "confirmed") {
        return Some(TotalKind::Receipt);
    }
    if owes || ["invoice", "bill", "statement"].iter().any(|word| has_word(&subject, word)) || matches!(local.as_str(), "billing" | "invoice" | "invoices") {
        return Some(if settled && !owes { TotalKind::Receipt } else { TotalKind::Invoice });
    }
    if ["receipt", "order", "purchase", "payment received", "payment confirmation", "you paid", "paid"].iter().any(|word| has_word(&subject, word))
        || matches!(local.as_str(), "receipts" | "receipt" | "orders" | "payments")
    {
        return Some(TotalKind::Receipt);
    }
    None
}

/// The amount after the strongest total phrase that has one, where all such name the same.
/// `back`: the mail is about a refund, else what one would come to isn't the total.
fn total_amount(text: &str, low: &str, back: bool) -> Option<String> {
    for group in TOTALS {
        let mut best: Option<(usize, String)> = None;
        let mut several = false;
        for phrase in group.iter().filter(|p| back || !p.starts_with("refund")) {
            let mut from = 0;
            while let Some(at) = low[from..].find(phrase) {
                let at = from + at;
                from = at + phrase.len();
                if !word_at(low, at, phrase.len()) {
                    continue;
                }
                // "Subtotal" and "Sub-total" aren't a total.
                if *phrase == "total" && (low[..at].ends_with("sub") || low[..at].ends_with("sub-")) {
                    continue;
                }
                if let Some(amount) = money_after(text, low, at + phrase.len()) {
                    several |= best.as_ref().is_some_and(|(_, other)| *other != amount);
                    if best.as_ref().is_none_or(|(last, _)| at > *last) {
                        best = Some((at, amount));
                    }
                }
            }
        }
        if let Some((_, amount)) = best {
            return (!several).then_some(amount);
        }
    }
    None
}

/// The first money token after a total phrase: on its line, or on the next line that has words.
fn money_after(text: &str, low: &str, at: usize) -> Option<String> {
    let line_end = low[at..].find('\n').map_or(low.len(), |i| at + i);
    if let Some(amount) = money_in(text, low, at, bound(text, (at + 50).min(line_end))) {
        return Some(amount);
    }
    let mut line = line_end + 1;
    while low.as_bytes().get(line) == Some(&b'\n') {
        line += 1;
    }
    if line >= low.len() {
        return None;
    }
    let next_end = low[line..].find('\n').map_or(low.len(), |i| line + i);
    money_in(text, low, line, bound(text, next_end))
}

/// The first money token in a range of the text.
fn money_in(s: &str, low: &str, from: usize, to: usize) -> Option<String> {
    let mut i = from;
    while i < to {
        if let Some((end, amount)) = money_at(s, low, i) {
            if let Some(amount) = amount {
                return Some(amount);
            }
            // A number that isn't an amount is one token: its own tail isn't read again.
            i = end.max(i + 1);
            continue;
        }
        i += s[i..].chars().next().map_or(1, char::len_utf8);
    }
    None
}

/// The money token written at a position: its end, and the amount when what stands there is one.
/// A number with no currency sign or code is a quantity, not an amount, and one out of range
/// isn't either: both still end where they end, so the text after them is read next.
pub(super) fn money_at(s: &str, low: &str, at: usize) -> Option<(usize, Option<String>)> {
    if s[..at].chars().next_back().is_some_and(|c| c.is_ascii_alphanumeric()) {
        return None;
    }
    for sign in SIGNS {
        if !low.get(at..at + sign.len()).is_some_and(|written| written.eq_ignore_ascii_case(sign)) {
            continue;
        }
        let after = skip_spaces(s, at + sign.len());
        let Some((end, value)) = number_at(s, after) else { return Some((at + sign.len(), None)) };
        let amount = worth(value).then(|| format!("{}{}", &s[at..at + sign.len()], &s[after..end]));
        return Some((end, amount));
    }
    for code in CODES {
        if !low.get(at..at + code.len()).is_some_and(|written| written.eq_ignore_ascii_case(code)) || s.as_bytes().get(at + code.len()) != Some(&b' ') {
            continue;
        }
        let after = at + code.len() + 1;
        let Some((end, value)) = number_at(s, after) else { return Some((at + code.len(), None)) };
        let amount = worth(value).then(|| format!("{} {}", &s[at..at + code.len()], &s[after..end]));
        return Some((end, amount));
    }
    let (end, value) = number_at(s, at)?;
    if !worth(value) {
        return Some((end, None));
    }
    // Only a code word after the number makes it an amount ("42.18 CHF").
    if s.as_bytes().get(end) == Some(&b' ') {
        let after = end + 1;
        if let Some(code) = CODES.iter().find(|code| {
            low.get(after..after + code.len()).is_some_and(|written| written.eq_ignore_ascii_case(code)) && low[after + code.len()..].chars().next().is_none_or(|c| !c.is_ascii_alphanumeric())
        }) {
            return Some((after + code.len(), Some(format!("{} {}", &s[at..end], &s[after..after + code.len()]))));
        }
    }
    Some((end, None))
}

/// The order or invoice number: the subject first, then the head.
pub(crate) fn reference_in(orig: &str, low: &str) -> Option<String> {
    let mut from = 0;
    while from < low.len() {
        let order = low[from..].find("order").map(|at| from + at);
        let invoice = low[from..].find("invoice").map(|at| from + at);
        let (at, len) = match (order, invoice) {
            (None, None) => break,
            (Some(order), None) => (order, 5),
            (None, Some(invoice)) => (invoice, 7),
            (Some(order), Some(invoice)) if order <= invoice => (order, 5),
            (Some(_), Some(invoice)) => (invoice, 7),
        };
        from = at + len;
        if !word_at(low, at, len) {
            continue;
        }
        if let Some(found) = reference_after(orig, low, at + len, len == 5) {
            return Some(found);
        }
    }
    None
}

/// The number written after "order" or "invoice", where it can be one.
fn reference_after(orig: &str, low: &str, at: usize, order: bool) -> Option<String> {
    let mut i = skip_spaces(orig, at);
    if low.as_bytes().get(i) == Some(&b'#') {
        i = skip_spaces(orig, i + 1);
    } else {
        for word in ["number", "no."] {
            if low.get(i..i + word.len()).is_some_and(|written| written == word) && phrase_at(low, i, word) {
                i = skip_spaces(orig, i + word.len());
                break;
            }
        }
        if low.as_bytes().get(i) == Some(&b':') {
            i = skip_spaces(orig, i + 1);
        }
    }
    let b = orig.as_bytes();
    let start = i;
    let mut end = i;
    while end < b.len() && (b[end].is_ascii_alphanumeric() || b[end] == b'-') {
        end += 1;
    }
    if end == start {
        return None;
    }
    let number = &orig[start..end];
    let digits = number.bytes().filter(u8::is_ascii_digit).count();
    ((3..=24).contains(&number.len()) && digits > 0 && (!order || digits >= 3)).then(|| number.to_owned())
}

/// A number a sender wrote in its markup: three to 24 letters, digits and '-'.
fn reference_number(s: &str) -> Option<String> {
    let number = s.trim().trim_start_matches('#');
    ((3..=24).contains(&number.len()) && number.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')).then(|| number.to_owned())
}

/// Whether a value can be an amount: more than nothing, and not beyond ten million.
fn worth(value: f64) -> bool {
    value > 0.0 && value <= 10_000_000.0
}

/// A number as a total is written: digits with thousands groups of exactly three and a fraction
/// of exactly two digits, which must stand clear of any other digit or letter. Returns its end
/// and its value.
pub(crate) fn number_at(s: &str, at: usize) -> Option<(usize, f64)> {
    let b = s.as_bytes();
    if !b.get(at).is_some_and(u8::is_ascii_digit) {
        return None;
    }
    if at > 0 && b[at - 1].is_ascii_alphanumeric() {
        return None;
    }
    let mut end = at;
    while end < b.len() && b[end].is_ascii_digit() {
        end += 1;
    }
    let mut fraction: Option<usize> = None;
    while end < b.len() {
        let separator = b[end];
        if !(separator == b',' || separator == b'.' || separator == b' ') {
            break;
        }
        let mut next = end + 1;
        while next < b.len() && b[next].is_ascii_digit() && next - (end + 1) < 4 {
            next += 1;
        }
        let run = next - (end + 1);
        let more = b.get(next).is_some_and(u8::is_ascii_digit);
        if run == 3 && !more {
            end = next;
            continue;
        }
        if run == 2 && !more && (separator == b',' || separator == b'.') {
            fraction = Some(end);
            end = next;
        }
        break;
    }
    if end == at || b.get(end).is_some_and(|c| c.is_ascii_alphanumeric()) {
        return None;
    }
    if b.get(end).is_some_and(|c| *c == b'.' || *c == b',') && b.get(end + 1).is_some_and(u8::is_ascii_digit) {
        return None;
    }
    let (whole, part) = match fraction {
        Some(separator) => (&s[at..separator], Some(&s[separator + 1..end])),
        None => (&s[at..end], None),
    };
    let digits: String = whole.chars().filter(char::is_ascii_digit).collect();
    let mut value = digits.parse::<f64>().ok()?;
    if let Some(part) = part
        && let Ok(part) = part.parse::<f64>()
    {
        value += part / 100.0;
    }
    Some((end, value))
}

/// The spaces after a position.
pub(super) fn skip_spaces(s: &str, at: usize) -> usize {
    let mut i = at;
    while i < s.len() && s.as_bytes()[i].is_ascii_whitespace() {
        i += 1;
    }
    i
}

/// An invoice's due date: the first date written within 40 bytes after a "due".
fn due_date(s: &Source<'_>, text: &str) -> Option<Wall> {
    for hay in [s.subject, text] {
        let low = hay.to_ascii_lowercase();
        let mut from = 0;
        while let Some(at) = low[from..].find("due") {
            let at = from + at;
            from = at + 3;
            if !word_at(&low, at, 3) {
                continue;
            }
            let to = bound(hay, at + 3 + 40);
            if let Some(wall) = date_in(hay, &low, at + 3, to, s.date_ms) {
                return Some(wall);
            }
        }
    }
    None
}

/// The first date in a range: "2026-12-05", "December 5, 2026", "Dec 5, 2026", "5 December 2026"
/// or "Dec 5", which takes the year that puts it on or after date_ms.
fn date_in(hay: &str, low: &str, from: usize, to: usize, date_ms: i64) -> Option<Wall> {
    let mut i = from;
    while i < to {
        if i + 10 <= to
            && let Some(wall) = iso_date(hay, i)
        {
            return Some(wall);
        }
        if let Some(wall) = month_date(hay, low, i, date_ms) {
            return Some(wall);
        }
        if let Some(wall) = day_month_date(hay, low, i) {
            return Some(wall);
        }
        i += hay[i..].chars().next().map_or(1, char::len_utf8);
    }
    None
}

/// A date written as "2026-12-05".
fn iso_date(s: &str, at: usize) -> Option<Wall> {
    let b = s.as_bytes().get(at..at + 10)?;
    let digits = |range: Range<usize>| b[range].iter().all(u8::is_ascii_digit);
    if b[4] != b'-' || b[7] != b'-' || !digits(0..4) || !digits(5..7) || !digits(8..10) {
        return None;
    }
    wall(&s[at..at + 10])
}

/// A date written month first: "December 5, 2026", "Dec 5, 2026" or "Dec 5".
fn month_date(hay: &str, low: &str, at: usize, date_ms: i64) -> Option<Wall> {
    let (month, len) = month_at(low, at)?;
    let after = at + len;
    let day_at = skip_spaces(hay, after);
    if day_at == after {
        return None;
    }
    let (day, end) = small_number(hay, day_at)?;
    if day > 31 {
        return None;
    }
    let comma = skip_spaces(hay, end);
    let year_at_byte = if hay.as_bytes().get(comma) == Some(&b',') { skip_spaces(hay, comma + 1) } else { comma };
    match year_of(hay, year_at_byte) {
        Some((year, _)) => civil(year, month, day),
        None => civil(year_for(month, day, date_ms), month, day),
    }
}

/// A date written day first: "5 December 2026".
fn day_month_date(hay: &str, low: &str, at: usize) -> Option<Wall> {
    let (day, end) = small_number(hay, at)?;
    if day > 31 {
        return None;
    }
    let month_at_byte = skip_spaces(hay, end);
    if month_at_byte == end {
        return None;
    }
    let (month, len) = month_at(low, month_at_byte)?;
    let year_at_byte = skip_spaces(hay, month_at_byte + len);
    if year_at_byte == month_at_byte + len {
        return None;
    }
    let (year, _) = year_of(hay, year_at_byte)?;
    civil(year, month, day)
}

/// The month written at a position, as its number and its length.
fn month_at(low: &str, at: usize) -> Option<(i64, usize)> {
    for (n, (full, abbr)) in MONTHS.iter().enumerate() {
        if low.get(at..at + full.len()).is_some_and(|written| written == *full) && word_at(low, at, full.len()) {
            return Some((n as i64 + 1, full.len()));
        }
        if low.get(at..at + abbr.len()).is_some_and(|written| written == *abbr) && word_at(low, at, abbr.len()) {
            return Some((n as i64 + 1, abbr.len()));
        }
    }
    None
}

/// A day written at a position: one or two digits.
fn small_number(s: &str, at: usize) -> Option<(i64, usize)> {
    let b = s.as_bytes();
    let mut end = at;
    while end < b.len() && b[end].is_ascii_digit() && end - at < 2 {
        end += 1;
    }
    if end == at || b.get(end).is_some_and(u8::is_ascii_digit) {
        return None;
    }
    let day = s[at..end].parse::<i64>().ok()?;
    (day > 0).then_some((day, end))
}

/// A year written at a position: four digits.
fn year_of(s: &str, at: usize) -> Option<(i64, usize)> {
    let end = at + 4;
    let b = s.as_bytes().get(at..end)?;
    if !b.iter().all(u8::is_ascii_digit) || s.as_bytes().get(end).is_some_and(u8::is_ascii_digit) {
        return None;
    }
    let year = s[at..end].parse::<i64>().ok()?;
    (1000..=9999).contains(&year).then_some((year, end))
}

/// The year a date written without one takes: the one that puts it on or after today.
fn year_for(month: i64, day: i64, date_ms: i64) -> i64 {
    let Ok(stamp) = jiff::Timestamp::from_millisecond(date_ms) else { return 2000 };
    let today = stamp.to_zoned(inbox_core::time::zone()).date();
    let year = i64::from(today.year());
    if (month, day) < (i64::from(today.month()), i64::from(today.day())) { year + 1 } else { year }
}

/// A whole day as a wall clock at midnight.
fn civil(year: i64, month: i64, day: i64) -> Option<Wall> {
    if !(1..=9999).contains(&year) {
        return None;
    }
    let date = jiff::civil::Date::new(year as i16, month as i8, day as i8).ok()?;
    let zoned = date.to_zoned(jiff::tz::TimeZone::UTC).ok()?;
    Some(Wall { ms: zoned.timestamp().as_millisecond(), date_only: true })
}

/// What the sender's markup says, before a package's link is settled.
#[derive(Default)]
struct Ld {
    flight: Option<Flight>,
    booking: Option<Booking>,
    parcel: Option<Parcel>,
    package: Option<Package>,
    total: Option<Total>,
    tracks: Vec<String>,
}

/// A ParcelDelivery as written: what it says, not yet what Inbox offers.
struct Parcel {
    number: Option<String>,
    named: Option<String>,
    url: Option<String>,
    status: Option<String>,
    arrives: Option<Wall>,
}

/// The JSON-LD blocks of the HTML, walked for what they say; the first of each kind wins.
fn json_ld(s: &Source<'_>) -> Ld {
    let mut ld = Ld::default();
    for block in blocks(s.html) {
        walk(&block, 0, &mut ld);
    }
    let raw = ld.parcel.take();
    let package = raw.and_then(|parcel| parcel_package(s, parcel, &ld.tracks));
    ld.package = package;
    ld
}

/// The JSON-LD blocks' values: every script whose type says ld+json, at most eight of 64 KiB.
fn blocks(html: Option<&str>) -> Vec<Value> {
    let Some(html) = html else { return Vec::new() };
    let html = cut(html, HTML_MAX);
    let low = html.to_ascii_lowercase();
    let mut out = Vec::new();
    let mut from = 0;
    while out.len() < BLOCKS {
        let Some(at) = low[from..].find("<script") else { break };
        let at = from + at;
        let Some(gt) = low[at..].find('>') else { break };
        let tag_end = at + gt;
        from = tag_end + 1;
        let is_json = attr(&html[at + 7..tag_end], "type").is_some_and(|kind| kind.to_ascii_lowercase().contains("ld+json"));
        if !is_json {
            continue;
        }
        let Some(close) = low[tag_end..].find("</script") else { break };
        let body_end = tag_end + close;
        from = body_end;
        let text = strip_comment(cut(&html[tag_end + 1..body_end], BLOCK_MAX).trim());
        if let Some(value) = json(text) {
            out.push(value);
        } else if text.contains('&')
            && let Some(value) = json(&decode(text))
        {
            out.push(value);
        }
    }
    out
}

/// A JSON-LD block some sender wrapped in an HTML comment.
fn strip_comment(text: &str) -> &str {
    match text.strip_prefix("<!--").and_then(|rest| rest.strip_suffix("-->")) {
        Some(inner) => inner.trim(),
        None => text,
    }
}

/// Every object in a value the walk reaches, ten levels deep and 64 entries wide.
fn walk(value: &Value, depth: usize, ld: &mut Ld) {
    if depth > DEPTH {
        return;
    }
    match value {
        Value::Array(items) => {
            for item in items.iter().take(ENTRIES) {
                walk(item, depth + 1, ld);
            }
        }
        Value::Object(map) => {
            object(map, ld);
            for (_, item) in map.iter().take(ENTRIES) {
                walk(item, depth + 1, ld);
            }
        }
        _ => {}
    }
}

/// One object's types, read for what it is: the first of each kind found is kept.
fn object(map: &Map<String, Value>, ld: &mut Ld) {
    for kind in types(map) {
        if kind.eq_ignore_ascii_case("FlightReservation") {
            if ld.flight.is_none() {
                ld.flight = flight(map);
            }
        } else if kind.eq_ignore_ascii_case("EventReservation") {
            if ld.booking.is_none() {
                ld.booking = booking(map, BookingKind::Event);
            }
        } else if kind.eq_ignore_ascii_case("FoodEstablishmentReservation") {
            if ld.booking.is_none() {
                ld.booking = booking(map, BookingKind::Restaurant);
            }
        } else if kind.eq_ignore_ascii_case("LodgingReservation") {
            if ld.booking.is_none() {
                ld.booking = booking(map, BookingKind::Hotel);
            }
        } else if kind.eq_ignore_ascii_case("ParcelDelivery") {
            if ld.parcel.is_none() {
                ld.parcel = parcel(map);
            }
        } else if kind.eq_ignore_ascii_case("Order") {
            if ld.total.is_none() {
                ld.total = order(map);
            }
        } else if kind.eq_ignore_ascii_case("Invoice") {
            if ld.total.is_none() {
                ld.total = invoice(map);
            }
        } else if kind.eq_ignore_ascii_case("TrackAction")
            && let Some(url) = target(map)
            && ld.tracks.len() < 8
        {
            ld.tracks.push(url);
        }
    }
}

/// An object's types, without schema.org's prefix.
fn types(map: &Map<String, Value>) -> Vec<&str> {
    let mut out: Vec<&str> = Vec::new();
    match map.get("@type") {
        Some(Value::String(kind)) => out.push(kind),
        Some(Value::Array(items)) => out.extend(items.iter().take(8).filter_map(Value::as_str)),
        _ => {}
    }
    out.iter().map(|kind| kind.strip_prefix("http://schema.org/").or_else(|| kind.strip_prefix("https://schema.org/").or_else(|| kind.strip_prefix("schema:"))).unwrap_or(kind)).collect()
}

/// A value's text: a string, a number as JSON writes it, or the first such in an array.
fn text(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text.clone()),
        Value::Number(number) => Some(number.to_string()),
        Value::Array(items) => items.iter().find_map(text),
        _ => None,
    }
}

/// A name-like value: its text, or an object's name.
fn name_value(value: &Value) -> Option<String> {
    text(value).or_else(|| value.get("name").and_then(text))
}

/// A state-like value: its text, or an object's @id or name.
fn label(value: &Value) -> Option<String> {
    text(value).or_else(|| value.get("@id").and_then(text)).or_else(|| value.get("name").and_then(text))
}

/// Whether a schema.org reservation has been cancelled.
fn reservation_cancelled(map: &Map<String, Value>) -> bool {
    map.get("reservationStatus")
        .and_then(label)
        .is_some_and(|status| status.to_ascii_lowercase().contains("cancel"))
}

/// A FlightReservation's flight.
fn flight(map: &Map<String, Value>) -> Option<Flight> {
    if reservation_cancelled(map) {
        return None;
    }
    let reservation = map.get("reservationFor").and_then(Value::as_object)?;
    let airline = reservation.get("airline");
    let iata = airline.and_then(|airline| airline.get("iataCode")).and_then(text)?.trim().to_ascii_uppercase();
    if iata.len() != 2 || !iata.bytes().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit()) {
        return None;
    }
    let written = reservation.get("flightNumber").and_then(text).unwrap_or_default().trim().to_ascii_uppercase();
    let digits = written.strip_prefix(iata.as_str()).unwrap_or(&written).trim();
    if !(1..=4).contains(&digits.len()) || !digits.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    Some(Flight {
        number: format!("{iata} {digits}"),
        airline: airline.and_then(|airline| airline.get("name")).and_then(text).and_then(|name| clean(&name, 40)),
        from: airport(reservation.get("departureAirport")),
        to: airport(reservation.get("arrivalAirport")),
        departs: reservation.get("departureTime").and_then(text).and_then(|time| wall(&time)),
        arrives: reservation.get("arrivalTime").and_then(text).and_then(|time| wall(&time)),
        confirmation: map.get("reservationNumber").and_then(text).and_then(|number| flight_ref(&number)),
    })
}

/// An airport's code: three letters, upper case.
fn airport(value: Option<&Value>) -> Option<String> {
    let value = value?;
    let raw = match value.get("iataCode") {
        Some(code) => text(code)?,
        None => text(value)?,
    };
    let code = raw.trim().to_ascii_uppercase();
    (code.len() == 3 && code.bytes().all(|c| c.is_ascii_uppercase())).then_some(code)
}

/// A flight's booking reference: five to twelve letters and digits.
fn flight_ref(s: &str) -> Option<String> {
    let reference = s.trim().to_ascii_uppercase();
    ((5..=12).contains(&reference.len()) && reference.bytes().all(|c| c.is_ascii_alphanumeric())).then_some(reference)
}

/// A booking's reference: four to twenty letters, digits and '-'.
fn booking_ref(s: &str) -> Option<String> {
    let reference = s.trim().to_ascii_uppercase();
    ((4..=20).contains(&reference.len()) && reference.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')).then_some(reference)
}

/// An event, a restaurant table or a hotel stay.
fn booking(map: &Map<String, Value>, kind: BookingKind) -> Option<Booking> {
    if reservation_cancelled(map) {
        return None;
    }
    let reservation = map.get("reservationFor").and_then(Value::as_object);
    let field = |key: &str| reservation.and_then(|reservation| reservation.get(key));
    let name = field("name").and_then(name_value).and_then(|name| clean(&name, 80));
    let place = match kind {
        BookingKind::Event => place_value(field("location")),
        BookingKind::Restaurant | BookingKind::Hotel => place_value(field("address")),
    };
    let (starts, ends): (&[&str], &[&str]) = match kind {
        BookingKind::Event => (&["startDate"], &["endDate"]),
        BookingKind::Restaurant => (&["startTime"], &[]),
        BookingKind::Hotel => (&["checkinTime", "checkinDate"], &["checkoutTime", "checkoutDate"]),
    };
    let starts = pick(map, reservation, starts).and_then(|time| wall(&time));
    let ends = pick(map, reservation, ends).and_then(|time| wall(&time));
    if name.is_none() && starts.is_none() {
        return None;
    }
    Some(Booking { kind, name, starts, ends, place, confirmation: map.get("reservationNumber").and_then(text).and_then(|number| booking_ref(&number)) })
}

/// The first of these keys the reservation, then its reservationFor, has as text.
fn pick(map: &Map<String, Value>, reservation: Option<&Map<String, Value>>, keys: &[&str]) -> Option<String> {
    keys.iter().find_map(|key| map.get(*key).and_then(text)).or_else(|| keys.iter().find_map(|key| reservation.and_then(|reservation| reservation.get(*key)).and_then(text)))
}

/// A place as it's written: a string, an object's name, or its address.
fn place_value(value: Option<&Value>) -> Option<String> {
    let value = value?;
    if let Some(written) = text(value) {
        return clean(&written, 80);
    }
    let map = value.as_object()?;
    if let Some(name) = map.get("name").and_then(text) {
        return clean(&name, 80);
    }
    let address = map.get("address").unwrap_or(value);
    let joined = match address.as_object() {
        Some(address) => {
            let street = address.get("streetAddress").and_then(text);
            let city = address.get("addressLocality").and_then(text);
            match (street, city) {
                (Some(street), Some(city)) => format!("{street}, {city}"),
                (Some(street), None) => street,
                (None, Some(city)) => city,
                (None, None) => return None,
            }
        }
        None => text(address)?,
    };
    clean(&joined, 80)
}

/// A ParcelDelivery's own fields.
fn parcel(map: &Map<String, Value>) -> Option<Parcel> {
    let parcel = Parcel {
        number: map.get("trackingNumber").and_then(text).and_then(|number| tracking_token(&number)),
        named: map.get("carrier").or_else(|| map.get("provider")).and_then(name_value),
        url: map.get("trackingUrl").and_then(text),
        status: map.get("deliveryStatus").and_then(label),
        arrives: map.get("expectedArrivalUntil").and_then(text).and_then(|time| wall(&time)),
    };
    (parcel.number.is_some() || parcel.named.is_some() || parcel.url.is_some() || parcel.status.is_some() || parcel.arrives.is_some()).then_some(parcel)
}

/// The card a marked-up parcel makes, its link chosen by the package's own rules.
fn parcel_package(s: &Source<'_>, parcel: Parcel, tracks: &[String]) -> Option<Package> {
    let head = head(s.subject, s.text);
    let carrier = carrier(s, &head, parcel.number.as_deref(), parcel.named.as_deref());
    let mut markup = Vec::new();
    if let Some(url) = parcel.url {
        markup.push(url);
    }
    markup.extend(tracks.iter().cloned());
    let stage = parcel.status.as_deref().and_then(stage_of_status);
    let link = package_link(s, carrier.as_deref(), parcel.number.as_deref(), &markup, cut(s.text, TEXT_MAX));
    let package = Package { stage, carrier, number: parcel.number, link, arrives: parcel.arrives };
    (package.stage.is_some() || package.carrier.is_some() || package.number.is_some() || package.link.is_some() || package.arrives.is_some()).then_some(package)
}

/// A tracking number a sender wrote in its markup: eight to 34 capitals and digits, six digits
/// or more.
fn tracking_token(s: &str) -> Option<String> {
    let token = s.trim().to_ascii_uppercase();
    ((8..=34).contains(&token.len()) && token.bytes().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit()) && token.bytes().filter(u8::is_ascii_digit).count() >= 6).then_some(token)
}

/// A TrackAction's target: a string, an object's url, or the first of an array.
fn target(map: &Map<String, Value>) -> Option<String> {
    let target = map.get("target")?;
    let target = match target {
        Value::Array(items) => items.first()?,
        other => other,
    };
    text(target).or_else(|| target.get("urlTemplate").and_then(text)).or_else(|| target.get("url").and_then(text))
}

/// A parcel's state as schema.org names it.
fn stage_of_status(status: &str) -> Option<Stage> {
    let low = status.to_ascii_lowercase();
    [("orderdelivered", Stage::Delivered), ("orderintransit", Stage::Shipped), ("outfordelivery", Stage::OutForDelivery), ("orderproblem", Stage::Problem), ("orderreturned", Stage::Problem), ("ordercancelled", Stage::Problem), ("orderprocessing", Stage::Preparing)]
        .into_iter()
        .find(|(name, _)| low.contains(name))
        .map(|(_, stage)| stage)
}

/// An Order: what it came to, and its number.
fn order(map: &Map<String, Value>) -> Option<Total> {
    let currency = map.get("priceCurrency").and_then(text);
    let amount = map.get("price").and_then(|price| amount(price, currency.as_deref())).or_else(|| map.get("totalPrice").and_then(|price| amount(price, currency.as_deref())))?;
    Some(Total { kind: TotalKind::Receipt, amount, due: None, reference: map.get("orderNumber").and_then(text).and_then(|number| reference_number(&number)) })
}

/// An Invoice: what is due, when, and its number; one already paid is a receipt, and one
/// cancelled or voided is dropped.
fn invoice(map: &Map<String, Value>) -> Option<Total> {
    let status = map.get("paymentStatus").and_then(label).map(|s| s.to_ascii_lowercase());
    if status.as_deref().is_some_and(|s| s.contains("cancel") || s.contains("void")) {
        return None;
    }
    let due = ["paymentDueDate", "paymentDue"].iter().find_map(|key| map.get(*key).and_then(text)).and_then(|time| wall(&time));
    let reference = map.get("confirmationNumber").and_then(text).and_then(|number| reference_number(&number));
    let amount = ["totalPaymentDue", "minimumPaymentDue"].iter().find_map(|key| map.get(*key).and_then(|due| amount(due, None)))?;
    let paid = status.as_deref().is_some_and(|s| s.contains("paymentcomplete"));
    Some(Total { kind: if paid { TotalKind::Receipt } else { TotalKind::Invoice }, amount, due, reference })
}

/// An amount written in markup: a number and its currency, or an object holding them.
fn amount(value: &Value, currency: Option<&str>) -> Option<String> {
    if let Some(map) = value.as_object() {
        let number = map.get("price").or_else(|| map.get("value")).and_then(text)?;
        let currency = map.get("priceCurrency").or_else(|| map.get("currency")).and_then(text);
        return money_from(&number, currency.as_deref());
    }
    money_from(&text(value)?, currency)
}

/// An amount as the reader shows it: a sign for dollars, euros, pounds and yen, and a code after
/// the number for any other currency.
fn money_from(value: &str, currency: Option<&str>) -> Option<String> {
    let number = json_number(value)?;
    if !worth(number) {
        return None;
    }
    let code = currency.unwrap_or_default().trim().to_ascii_uppercase();
    if code.len() != 3 || !code.bytes().all(|c| c.is_ascii_uppercase()) {
        return None;
    }
    Some(match code.as_str() {
        "USD" => format!("{}{}", "$", grouped(number, 2)),
        "EUR" => format!("{}{}", "€", grouped(number, 2)),
        "GBP" => format!("{}{}", "£", grouped(number, 2)),
        "JPY" => format!("{}{}", "¥", grouped(number, 0)),
        _ => format!("{} {code}", grouped(number, 2)),
    })
}

/// A number as markup writes it: a JSON number, or one written the way money is.
fn json_number(value: &str) -> Option<f64> {
    let value = value.trim();
    if let Ok(number) = value.parse::<f64>() {
        return Some(number);
    }
    let at = value.find(|c: char| c.is_ascii_digit())?;
    number_at(value, at).map(|(_, number)| number)
}

/// A number with ',' every three digits and a fraction of these many places.
fn grouped(value: f64, places: usize) -> String {
    let written = format!("{value:.places$}");
    let (whole, part) = written.split_once('.').unwrap_or((&written, ""));
    let mut out = String::with_capacity(written.len() + whole.len() / 3);
    for (i, c) in whole.chars().enumerate() {
        if i > 0 && (whole.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    if places > 0 {
        out.push('.');
        out.push_str(part);
    }
    out
}

/// A time as the sender wrote it: "2026-12-02T09:30", with seconds, a fraction and an offset if
/// written, or a day alone; the offset is dropped and the wall clock kept.
fn wall(s: &str) -> Option<Wall> {
    let b = s.as_bytes();
    let number = |from: usize, len: usize| -> Option<i64> {
        let digits = b.get(from..from + len)?;
        digits.iter().all(u8::is_ascii_digit).then(|| digits.iter().fold(0i64, |value, digit| value * 10 + i64::from(digit - b'0')))
    };
    let year = number(0, 4)?;
    let month = number(5, 2)?;
    let day = number(8, 2)?;
    if b.get(4) != Some(&b'-') || b.get(7) != Some(&b'-') {
        return None;
    }
    if b.len() == 10 {
        return civil(year, month, day);
    }
    if !matches!(b.get(10), Some(b'T' | b't')) || b.get(13) != Some(&b':') {
        return None;
    }
    let hour = number(11, 2)?;
    let minute = number(14, 2)?;
    let mut i = 16;
    let mut second = 0;
    if b.get(i) == Some(&b':') {
        second = number(i + 1, 2)?;
        i += 3;
    }
    if matches!(b.get(i), Some(b'.' | b',')) {
        let mut end = i + 1;
        while end < b.len() && b[end].is_ascii_digit() {
            end += 1;
        }
        if end == i + 1 {
            return None;
        }
        i = end;
    }
    if matches!(b.get(i), Some(b'Z' | b'z')) {
        i += 1;
    } else if matches!(b.get(i), Some(b'+' | b'-')) {
        let from = i + 1;
        let (hours, minutes, end) = if b.get(from + 2) == Some(&b':') { (number(from, 2)?, number(from + 3, 2)?, from + 5) } else { (number(from, 2)?, number(from + 2, 2)?, from + 4) };
        if hours > 23 || minutes > 59 {
            return None;
        }
        i = end;
    }
    if i != b.len() || !(1..=9999).contains(&year) {
        return None;
    }
    let time = jiff::civil::DateTime::new(year as i16, month as i8, day as i8, hour as i8, minute as i8, second as i8, 0).ok()?;
    let zoned = time.to_zoned(jiff::tz::TimeZone::UTC).ok()?;
    Some(Wall { ms: zoned.timestamp().as_millisecond(), date_only: false })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 2026-11-29T12:00:00Z, the day the tests read on.
    const DATE: i64 = 1_795_953_600_000;

    /// A message read from these words.
    fn source<'a>(subject: &'a str, from: Option<&'a str>, text: &'a str, html: Option<&'a str>) -> Source<'a> {
        Source { subject, from, text, html, authenticated: None, date_ms: DATE }
    }

    /// A wall clock as ms since the epoch: the time as written, read as if UTC.
    fn at(year: i16, month: i8, day: i8, hour: i8, minute: i8) -> i64 {
        let Ok(time) = jiff::civil::DateTime::new(year, month, day, hour, minute, 0, 0) else { panic!("{year}-{month}-{day} {hour}:{minute} isn't a time") };
        match time.to_zoned(jiff::tz::TimeZone::UTC) {
            Ok(zoned) => zoned.timestamp().as_millisecond(),
            Err(_) => panic!("UTC is a zone"),
        }
    }

    /// The rest that's read of each new mail, as `heuristic::snapshot_thread` asks for it.
    fn of_a_conversation(s: &Source<'_>) -> (usize, bool) {
        use crate::ai::{asks, preextract as p};
        let input = p::PreExtractInput { subject: s.subject, from_name: "Harbor", from_addr: "login@harbor.example", plain_text: s.text, html: s.html, attachments: &[], markup_facts: &[], authenticated_domain: s.authenticated, has_impostor: false, has_written_to: false, message_date_ms: s.date_ms };
        let pre = p::preextract(&input);
        let ask = asks::read(&asks::Message {
            subject: s.subject, text: &pre.visible_text, whole: s.text, first_name: "Jordan", addressed: asks::Addressed::Directly, others: &[], human: true, known: true, bulk: false, threaded: false,
            amount: !pre.amounts.is_empty(), due_ms: pre.due_date_ms, sent_ms: s.date_ms, code: false, invite: false, impostor_warns: false,
        });
        (pre.links.len(), ask == asks::Reading::default())
    }

    /// Mail put together at random from many scripts, spaces, code words and numbers: none may break the
    /// reading (each read here without the net under it). GLANCE_RUNS and GLANCE_SEED ask for more.
    #[test]
    fn no_mail_in_any_script_breaks_the_reading() {
        const PIECES: &[&str] = &[
            "Your login code is", "verification code", "code:", "the code", "OTP", "passcode", "sort code", "promo code", "case", "order", "call", "phone", "account", "Tel", "http", "https://harbor.example/a?b=", "<a href=\"https://ups.com/track?n=1Z\">",
            "482913", "482 913", "482-913", "4829", "K7Q2MX", "G-482913", "W3K9-QT2F", "1Z999AA10123456784", "$1,240.50", "€ 12,30", "£5", "CHF 20", "2026", "12 March 2026", "2026-12-25", "Total", "Invoice", "due", "tracking number", "shipped", "delivered",
            "until", "expires in 10 minutes", "within", "sign in", "log in", "Bestätigungscode", "code de vérification", "código", "人民币", "確認コード", "验证码", "인증번호", "код", "κωδικός", "ΚΩΔΙΚΌΣ", "رمز", "קוד", "รหัส", "कोड", "İ", "ẞ", "ß", "ﬁ", "é", "e\u{301}", "👍🏽", "👩‍👩‍👧",
            " ", "  ", "\u{a0}", "\u{3000}", "\u{2003}", "\u{202f}", "\u{2028}", "\u{85}", "\u{200b}", "\u{feff}", "\t", "\n", "\n\n", "\r\n", ".", ",", ":", "：", "-", "–", "—", "#", "%", "(", ")", "\"", "“", "<", ">", "&nbsp;", "\u{0}",
            "<script type=\"application/ld+json\">", "{\"@type\":\"Order\",\"price\":\"", "\"}", "</script>", "<p>", "</p>",
        ];
        let of = |name: &str| std::env::var(name).ok().and_then(|v| v.parse::<u64>().ok());
        let (runs, mut state) = (of("GLANCE_RUNS").unwrap_or(1_000), 0x9E37_79B9_7F4A_7C15_u64.wrapping_mul(of("GLANCE_SEED").unwrap_or(1).max(1)));
        let mut next = |below: usize| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state % below as u64) as usize
        };
        let mut found = 0;
        for _ in 0..runs {
            let mut mail = |most: usize| (0..=next(most)).map(|_| PIECES[next(PIECES.len())]).collect::<String>();
            let (subject, text, html, preview) = (mail(5), mail(26), mail(20), mail(10));
            let s = Source { subject: &subject, from: Some("login@harbor.example"), text: &text, html: Some(&html), authenticated: Some("harbor.example"), date_ms: 1_766_600_000_000 };
            let read = || {
                use inbox_core::signin as g;
                let _ = (facts(&s), facts_for_triage(&s).map(|(g, _)| may_say(&s, &g, true)), hush(&s, false));
                let _ = (complete(&subject, &preview, &text, Some(&html)), complete(&subject, &text, &text, None), copyable(&subject, &text, Some(&html)));
                let _ = (undone_by_phone(&text.to_ascii_lowercase()), plain_code(&subject, &preview), of_a_conversation(&s));
                for t in [&text, &html, &preview, &subject] {
                    let _ = (g::asks_for_device_code(&subject, t), g::device_code(&subject, t), g::intent(&subject, t), g::is_security_alert(&subject, t), g::life(t), g::lasts(t), g::link(Some(&html), t, Some("login@harbor.example")), inbox_core::html_to_text(t));
                }
                written_code(&subject, &text).is_some()
            };
            match std::panic::catch_unwind(std::panic::AssertUnwindSafe(read)) {
                Ok(code) => found += usize::from(code),
                Err(_) => panic!("broke on {subject:?} / {text:?} / {html:?} / {preview:?}"),
            }
        }
        assert!(found * 60 > runs as usize, "too few hold a code to read: {found} of {runs}");
    }

    /// The preview's end cuts a number, or it stands there whole.
    #[test]
    fn a_code_is_completed_only_where_the_preview_cuts_it() {
        const LOGIN: &str = "Your Harbor login code";
        for (preview, text, code) in [
            ("Your login code is 4829", "Your login code is 482913. It expires in 10 minutes.", Some("482913")),
            ("Your login code is 482913", "Your login code is 482913", Some("482913")),
            ("Your login code is 482913. It", "Your login code is 482913. It expires in 10 minutes.", Some("482913")),
            ("482913 is your Harbor login code.", "482913 is your Harbor login code.\n\nSupport code: 4829-1300", None),
            ("Your verification code is: Enter 4829", "Your verification code is:\n\nEnter 4829\n2026 Harbor Inc.", Some("4829")),
            ("Your verification code is: Enter 4829 2026", "Your verification code is:\n\nEnter 4829\n2026 Harbor Inc.", None),
        ] {
            assert_eq!(completed(LOGIN, preview, text, None).as_deref(), code, "{preview} / {text}");
        }
    }

    #[test]
    fn a_code_for_a_door_or_a_locker_is_no_sign_in() {
        assert_eq!(code("Ready to collect", "Order number 558120. Your pick-up code is 9031."), None);
        assert_eq!(code("Your stay", "The door code: 4417. The gate code is 2290."), None);
        assert_eq!(code("Signing in", "Your code is 903112.").as_deref(), Some("903112"));
        assert_eq!(code("Signing in", "Your pickup is booked. Your code is 903112.").as_deref(), Some("903112"));
    }

    #[test]
    fn a_code_is_shown_only_where_nothing_competes_for_it() {
        // Four real mistakes: a court's case, a locker's telephone, the door's old code, a card's PIN.
        assert_eq!(code("Your access code for case FC-2026-7180", "A document has been served on you.\n\nCase: FC-2026-7180\n\nTo view it enter:\n\nAccess code: 7714-0926").as_deref(), Some("77140926"));
        assert_eq!(code("Ready in locker 27", "OPEN IT  582 914\n\nThe code works once. If you close the door with something inside, call 555-0171."), None);
        assert_eq!(code("New door code from Monday", "Old code: 9135 - stops working Sunday\nNew code: 2748 - from Monday"), None);
        for half in ["4829-KTXW", "W3K9-4829", "KTXW-4829", "4829\u{2013}1175", "KTXW\u{2013}4829", "KTX-K7Q2MX", "4829-KTX"] {
            assert_eq!(code("Sign in to Harbor", &format!("Your code is {half}.")), None, "{half}: half a code is none");
        }
        for (whole, copied) in [("482913", "482913"), ("482-913", "482913"), ("G-482913", "482913"), ("OTP-482913", "482913"), ("K7Q2MX", "K7Q2MX")] {
            let text = format!("Your code is {whole}. You're signing in on a new device.\n\n\u{a9} 2019-2026 Harbor");
            assert_eq!(code("Sign in to Harbor", &text).as_deref(), Some(copied), "{whole}");
        }
        assert_eq!(code("Sign in to Harbor", "Your device code is 482913."), None);
        for (text, copied) in [("Your code is 482913\u{2014}Harbor will never ask for it.", Some("482913")), ("Your code is 482913\u{2014}K7Q2MX.", Some("482913")), ("Your code is 4829\u{2014}HARB.", None)] {
            assert_eq!(code("Sign in to Harbor", text).as_deref(), copied, "{text}");
        }
        // What only the HTML calls a device code is one, whatever stands in the plain part.
        let plain = "Your code is 482913. Sign in to Harbor.";
        for (html, shown) in [("<p>Your device code is <b>482913</b>.</p>", false), ("<p>Your code is <b>482913</b>, for your new device.</p>", true)] {
            let s = source("Sign in to Harbor", None, plain, Some(html));
            assert_eq!([read(&s), read_for_triage(&s).map(|(g, _)| g)].map(|g| matches!(g, Some(Glance::Code(_)))), [shown; 2], "{html}");
        }
        assert_eq!(code("A gift card", "Card code: CKGF-88TL-QM20-4VXE\nPIN: 3106"), None);
        assert_eq!(code("Your code is inside", "YOUR CODE: WOOLLY25\n\n25% off one full-price knit."), None);
        // A meeting's and a locker's, for another day; one to sign in from a shop with lockers isn't.
        assert_eq!(code("Kitchen drawings", "Join the meeting\nMeeting ID: 833 1192 0574\nPasscode: 440821"), None);
        assert_eq!(code("Ready to collect", "Your parcel is in the locker.\nOpen code: 603 482\nCollect by: Thursday"), None);
        assert_eq!(code("Sign in to BoxNook", "Your sign-in code is 603482. Find your locker in the app.").as_deref(), Some("603482"));
        // Two of them, and no telling which.
        assert_eq!(code("Signing in", "Your code is 482913. Your code is 903112."), None);
        // On a line of its own, below an empty one; and in the middle of things.
        assert_eq!(code("Signing in", "Here's the code to finish:\r\n\r\n604 118\r\n\r\nWe never call to ask for this code.").as_deref(), Some("604118"));
        assert_eq!(code("OTP", "Your One Time Passcode (OTP) to login to Harbor is <b>027713</b>.<br>Company code: MERID01").as_deref(), Some("027713"));
        // The same one twice, a case's number beside it, and a phone's further on.
        assert_eq!(code("604118 is your Tern code", "Your Tern code: 604118. Questions? Call 555-0171. Ref 7730021.").as_deref(), Some("604118"));
        assert_eq!(code("Sign in", "Your verification code for account 44710: 482913").as_deref(), Some("482913"));
    }

    #[test]
    fn a_card_says_nothing_over_hard_mail_or_an_invented_bill() {
        let s = |subject, from, text, authenticated| Source { subject, from: Some(from), text, html: None, authenticated, date_ms: DATE };
        let bill = "Invoice\n\nAmount due: $48.10\nDue January 4, 2027";
        let shown = |s: &Source<'_>, known| card(s, known).is_some();
        // Shown to be who they say, or somebody the person knows.
        assert!(shown(&s("Your invoice", "bills@alder.com", bill, Some("alder.com")), false));
        assert!(shown(&s("Your invoice", "bills@alder.com", bill, None), true));
        assert!(!shown(&s("Your invoice", "bills@alder.com", bill, None), false));
        assert!(!shown(&s("Your invoice", "bills@alder.com", bill, Some("else.net")), false));
        let invented = format!("{bill}\n\nIf you did NOT authorize this transaction, call our Billing Department immediately at +1 (555) 555-0186.");
        assert!(!shown(&s("Your invoice", "bills@alder.com", &invented, Some("alder.com")), true));
        // Nothing over an urn, but it's still read for whoever looks for it.
        let urn = s("Your order has shipped", "orders@keepsakes.com", "Your order has shipped.\n\n1 x Keepsake urn\n\nWe are sorry for your loss.", Some("keepsakes.com"));
        assert!(read(&urn).is_some() && !shown(&urn, true));
    }

    #[test]
    fn a_banks_sort_code_is_no_sign_in() {
        assert_eq!(code("Frames for the spring show", "Please pay into:\nSort code: 60-83-71\nAccount number: 44820193"), None);
        assert_eq!(code("Frames", "SWIFT code: NWBKGB2L, account 44820193"), None);
        assert_eq!(code("Hello", "Your code: 448201").as_deref(), Some("448201"));
        assert_eq!(code("Wages", "Bank code: 10020030\nAccount number: 44820193"), None);
        // A bank's own sign-in codes.
        assert_eq!(code("Signing in", "Your First Union Bank code: 482913").as_deref(), Some("482913"));
        assert_eq!(code("Sign in to your account", "Someone is signing in to your account.\n\nBank code: 482913\n\nIt works for 10 minutes.").as_deref(), Some("482913"));
    }

    fn code_glance(code: &str) -> Option<Glance> {
        Some(Glance::Code(Code { code: code.to_owned() }))
    }

    fn package(stage: Option<Stage>, carrier: Option<&str>, number: Option<&str>, link: Option<&str>) -> Option<Glance> {
        Some(Glance::Package(Package { stage, carrier: carrier.map(|text| text.to_owned()), number: number.map(|text| text.to_owned()), link: link.map(|text| text.to_owned()), arrives: None }))
    }

    #[test]
    fn a_sign_in_code_is_read() {
        let s = source("Your Lumen sign-in code", None, "Your sign-in code is 482913. It expires in 10 minutes.", None);
        assert_eq!(read(&s), code_glance("482913"));
    }

    #[test]
    fn a_code_written_with_a_hyphen_is_read() {
        let s = source("482-913 is your Slack confirmation code", None, "", None);
        assert_eq!(read(&s), code_glance("482913"));
    }

    #[test]
    fn a_code_written_with_a_letter_prefix_is_read() {
        let s = source("G-482913 is your Google verification code", None, "", None);
        assert_eq!(read(&s), code_glance("482913"));
    }

    #[test]
    fn a_code_of_letters_and_digits_still_follows_its_phrase() {
        let s = source("", None, "Your verification code is K7Q2MX", None);
        assert_eq!(read(&s), code_glance("K7Q2MX"));
    }

    #[test]
    fn a_promo_code_is_not_a_sign_in_code() {
        let s = source("20% off everything", None, "Use code SAVE20 at checkout. Your code: SAVE2026", None);
        assert_eq!(read(&s), None);
    }

    #[test]
    fn a_booking_confirmation_code_is_not_a_sign_in_code() {
        let s = source("Your booking confirmation", None, "Confirmation code: 84736251", None);
        assert_eq!(read(&s), None);
    }

    #[test]
    fn a_phone_number_after_code_is_not_a_code() {
        let s = source("", None, "Questions about your code? Call 1-800-555-0199.", None);
        assert_eq!(read(&s), None);
    }

    #[test]
    fn a_code_is_read_past_the_orders_in_the_text() {
        let s = source("Security alert", None, "Order #123456 shipped. Your verification code is 482913.", None);
        assert_eq!(read(&s), code_glance("482913"));
    }

    #[test]
    fn a_parcel_with_its_own_tracking_page() {
        let text = "Your Pinecone Books order has shipped\n\nIt should arrive within 2 working days.\n\nTracking number: P123456789\nhttps://parcelpath.example/track/P123456789\n\nParcelpath";
        let s = source("Shipped: your Pinecone Books order", Some("updates@parcelpath.example"), text, None);
        assert_eq!(read(&s), package(Some(Stage::Shipped), None, Some("P123456789"), Some("https://parcelpath.example/track/P123456789")));
    }

    #[test]
    fn a_parcel_is_not_where_it_would_be_later() {
        let text = "Your order is running late. The new delivery date is Monday.\n\nYou can cancel for a full refund until the parcel is out for delivery.";
        assert_eq!(read(&source("A change to your delivery date", None, text, None)), None);
        assert_eq!(stage_of("your order", "we'll write to you when your parcel has shipped."), None);
        assert_eq!(stage_of("your order", "your parcel has shipped."), Some(Stage::Shipped));
    }

    #[test]
    fn a_parcel_out_for_delivery_today() {
        let s = source("Arriving today between 8:00 and 14:00", None, "Your parcel is out for delivery", None);
        assert_eq!(read(&s), package(Some(Stage::OutForDelivery), None, None, None));
    }

    #[test]
    fn a_parcel_nobody_was_home_for() {
        let s = source("Your parcel could not be delivered", None, "We tried at 14:05 and nobody was home. Pick it up from 5 January. Tracking 1Z999AA10123456784.", None);
        assert!(matches!(read(&s), Some(Glance::Package(p)) if p.stage == Some(Stage::Problem)));
        // One that says nothing of where it is isn't said to have shipped.
        let s = source("Your parcel", None, "The tracking number for your parcel is 1Z999AA10123456784.", None);
        assert!(read_for_triage(&s).is_none(), "{:?}", read_for_triage(&s));
    }

    #[test]
    fn a_delivered_parcel() {
        let s = source("Delivered: your parcel from Kiln Hardware", None, "Your parcel was left in the porch.", None);
        assert_eq!(read(&s), package(Some(Stage::Delivered), None, None, None));
    }

    #[test]
    fn a_release_note_is_not_a_parcel() {
        let s = source("We've shipped new features", None, "This month we shipped dark mode.", None);
        assert_eq!(read(&s), None);
    }

    #[test]
    fn a_ups_number_is_tracked_on_ups() {
        let s = source("UPS Update: Package Scheduled for Delivery Today", Some("mcinfo@ups.com"), "Tracking Number: 1Z999AA10123456784", None);
        assert_eq!(read(&s), package(None, Some("UPS"), Some("1Z999AA10123456784"), Some("https://www.ups.com/track?tracknum=1Z999AA10123456784")));
    }

    #[test]
    fn a_tracking_link_to_another_domain_is_not_offered() {
        let s = source("Your order has shipped", Some("updates@parcelpath.example"), "Track it: https://evil.example/track/123", None);
        assert_eq!(read(&s), package(Some(Stage::Shipped), None, None, None));
    }

    #[test]
    fn a_receipt_comes_to_its_total() {
        let text = "Thanks for your order\n\nOrder 48213 · 28 Nov\n\nFlat white × 2 $9.00\nSubtotal $9.00\nDelivery $3.50\nTotal $12.50";
        let s = source("Your receipt from Harbor Coffee Co.", Some("receipts@harborcoffee.example"), text, None);
        let total = Total { kind: TotalKind::Receipt, amount: "$12.50".to_owned(), due: None, reference: Some("48213".to_owned()) };
        assert_eq!(read(&s), Some(Glance::Total(total)));
    }

    #[test]
    fn a_mailbox_name_does_not_make_a_paid_order_an_invoice() {
        let kind = |subject, from, text| total_kind(&Source { subject, from: Some(from), text, ..Source::default() });
        assert_eq!(kind("Order 30088 confirmed", "billing@pagewell.example", "Total: £18.00"), Some(TotalKind::Receipt));
        assert_eq!(kind("Your December invoice", "billing@studio.example", "Total: £18.00\nPaid in full, thank you."), Some(TotalKind::Receipt));
        assert_eq!(kind("Your December invoice", "billing@studio.example", "Total: £18.00\nPlease pay by 28 December."), Some(TotalKind::Invoice));
        assert_eq!(kind("Balance due: £18.00", "receipts@studio.example", "Total: £18.00"), Some(TotalKind::Invoice));
        assert_eq!(kind("December", "billing@studio.example", "Total: £18.00"), Some(TotalKind::Invoice));
        // An open invoice with "Amount paid $0.00" and "Amount due $42.00" / "Total due $42.00"
        // (or "$0.00" alone) is NEVER marked paid.
        let open = source("Invoice #ST-102", Some("billing@stripe.example"), "Amount paid $0.00\nAmount due $42.00", None);
        assert_eq!(read(&open), Some(Glance::Total(Total { kind: TotalKind::Invoice, amount: "$42.00".into(), due: None, reference: Some("ST-102".into()) })));
        let open_total_due = source("Invoice #ST-104", Some("billing@stripe.example"), "Amount paid $0.00. Total due $42.00.", None);
        assert_eq!(read(&open_total_due), Some(Glance::Total(Total { kind: TotalKind::Invoice, amount: "$42.00".into(), due: None, reference: Some("ST-104".into()) })));
        let zero_only = source("Invoice #ST-103", Some("billing@stripe.example"), "Amount paid $0.00", None);
        assert_eq!(read(&zero_only), None);
    }

    #[test]
    fn an_invoice_comes_to_its_total_and_its_due_date() {
        let s = source("Invoice INV-2041 from Studio North", None, "Amount due: €1.204,00\nDue date: December 5, 2026", None);
        let total = Total { kind: TotalKind::Invoice, amount: "€1.204,00".to_owned(), due: Some(Wall { ms: at(2026, 12, 5, 0, 0), date_only: true }), reference: Some("INV-2041".to_owned()) };
        assert_eq!(read(&s), Some(Glance::Total(total)));
        // Cancelled or voided invoices produce no total card.
        assert_eq!(read(&source("Invoice INV-7 cancelled", Some("billing@harbor.example"), "Invoice cancelled, original amount due $84.20", None)), None);
        assert_eq!(read(&source("Void invoice #8", Some("billing@harbor.example"), "This invoice has been voided. Amount due: $84.20", None)), None);
        let ld_void = r#"<script type="application/ld+json">{"@context":"https://schema.org","@type":"Invoice","confirmationNumber":"INV-7","paymentStatus":"http://schema.org/PaymentCancelled","totalPaymentDue":{"@type":"PriceSpecification","price":84.20,"priceCurrency":"USD"}}</script>"#;
        assert_eq!(read(&source("Invoice INV-7", Some("billing@harbor.example"), "", Some(ld_void))), None);
    }

    #[test]
    fn cancelled_reservations_are_dropped() {
        let flight_html = r#"<script type="application/ld+json">{"@context":"http://schema.org","@type":"FlightReservation","reservationNumber":"K7Q2MX","reservationStatus":"http://schema.org/ReservationCancelled","reservationFor":{"@type":"Flight","flightNumber":"214","airline":{"@type":"Airline","name":"Northwind","iataCode":"NW"},"departureAirport":{"@type":"Airport","iataCode":"SFO"},"departureTime":"2026-12-27T09:30:00-08:00","arrivalAirport":{"@type":"Airport","iataCode":"DEN"},"arrivalTime":"2026-12-27T13:05:00-07:00"}}</script>"#;
        assert_eq!(read(&source("Flight cancelled", Some("reservations@northwind.example"), "", Some(flight_html))), None);
        let booking_html = r#"<script type="application/ld+json">{"@context":"https://schema.org","@type":"FoodEstablishmentReservation","reservationNumber":"TBL-9","reservationStatus":"https://schema.org/ReservationCancelled","reservationFor":{"@type":"FoodEstablishment","name":"The Pier Room"},"startTime":"2026-12-27T19:00:00-08:00"}</script>"#;
        assert_eq!(read(&source("Reservation cancelled", Some("desk@pierroom.example"), "", Some(booking_html))), None);
    }

    #[test]
    fn a_saving_is_not_a_total() {
        let s = source("Spend $50, get $10 back", None, "Total savings $10.00", None);
        assert_eq!(read(&s), None);
    }

    #[test]
    fn a_marked_up_flight() {
        let html = r#"<script type="application/ld+json">{"@context":"http://schema.org","@type":"FlightReservation","reservationNumber":"K7Q2MX","reservationFor":{"@type":"Flight","flightNumber":"1234","airline":{"@type":"Airline","name":"United","iataCode":"UA"},"departureAirport":{"@type":"Airport","iataCode":"SFO"},"departureTime":"2026-12-02T09:30:00-08:00","arrivalAirport":{"@type":"Airport","iataCode":"JFK"},"arrivalTime":"2026-12-02T18:05:00-05:00"}}</script>"#;
        let s = source("", None, "Your confirmation code is K7Q2MX", Some(html));
        let flight = Flight {
            number: "UA 1234".to_owned(),
            airline: Some("United".to_owned()),
            from: Some("SFO".to_owned()),
            to: Some("JFK".to_owned()),
            departs: Some(Wall { ms: at(2026, 12, 2, 9, 30), date_only: false }),
            arrives: Some(Wall { ms: at(2026, 12, 2, 18, 5), date_only: false }),
            confirmation: Some("K7Q2MX".to_owned()),
        };
        assert_eq!(read(&s), Some(Glance::Flight(flight)));
    }

    #[test]
    fn a_marked_up_booking() {
        let html = r#"<script type="application/ld+json">{"@context":"https://schema.org","@type":"EventReservation","reservationFor":{"@type":"Event","name":"Nils Frahm","startDate":"2026-12-12T20:00:00+01:00","location":{"@type":"Place","name":"Funkhaus"}}}</script>"#;
        let s = source("", None, "", Some(html));
        let booking = Booking { kind: BookingKind::Event, name: Some("Nils Frahm".to_owned()), starts: Some(Wall { ms: at(2026, 12, 12, 20, 0), date_only: false }), ends: None, place: Some("Funkhaus".to_owned()), confirmation: None };
        assert_eq!(read(&s), Some(Glance::Booking(booking)));
    }

    #[test]
    fn a_marked_up_parcel_gets_the_carriers_link() {
        let html = r#"<script type="application/ld+json">{"@context":"https://schema.org","@type":"ParcelDelivery","trackingNumber":"1Z999AA10123456784","carrier":{"@type":"Organization","name":"UPS"},"trackingUrl":"https://phish.example/t"}</script>"#;
        let s = source("", Some("shop@store.example"), "", Some(html));
        assert_eq!(read(&s), package(None, Some("UPS"), Some("1Z999AA10123456784"), Some("https://www.ups.com/track?tracknum=1Z999AA10123456784")));
    }

    #[test]
    fn a_marked_up_order() {
        let html = r#"<script type="application/ld+json">{"@context":"https://schema.org","@type":"Order","price":"42.18","priceCurrency":"USD","orderNumber":"112-4455"}</script>"#;
        let s = source("", None, "", Some(html));
        let total = Total { kind: TotalKind::Receipt, amount: "$42.18".to_owned(), due: None, reference: Some("112-4455".to_owned()) };
        assert_eq!(read(&s), Some(Glance::Total(total)));
    }

    #[test]
    fn hostile_mail_is_read_without_panicking() {
        let digits = "7".repeat(1024 * 1024);
        let deep = format!("{}1{}", "[".repeat(5000), "]".repeat(5000));
        let html = format!(r#"<script type="application/ld+json">{deep}</script>"#);
        assert_eq!(read(&source("", None, &digits, Some(&html))), None);
        assert_eq!(read(&source("", None, "", Some(&html))), None);
        assert_eq!(read(&source("", None, "Your code is 482913 ✅ — é", None)), code_glance("482913"));
    }

    /// `written_code` is under no net, so a fault in it shows.
    #[test]
    fn a_code_is_read_after_every_kind_of_space() {
        for space in [' ', '\u{a0}', '\u{2003}', '\u{2009}', '\u{202f}', '\u{3000}'] {
            let text = format!("Your login code is{space}482913.{space}It expires in 10 minutes.");
            assert_eq!(written_code("Your Harbor login code", &text).as_deref(), Some("482913"), "{space:?}");
            assert_eq!(written_code(&format!("Your login code:{space}482913"), "").as_deref(), Some("482913"), "{space:?} in the subject");
            assert_eq!(written_code("Your order", &format!("Order{space}number{space}482913. Thank you.")), None, "{space:?}");
        }
    }

    /// Structured data nested past `MAX_JSON_DEPTH` is skipped.
    #[test]
    fn json_nested_too_deep_makes_no_card() {
        let html = |deep: usize| format!(r#"<script type="application/ld+json">{}{}</script>"#, "[".repeat(deep), "]".repeat(deep));
        assert_eq!((blocks(Some(&html(64))).len(), blocks(Some(&html(65))).len()), (1, 0));
    }

    /// The same mail says the same, whichever space its numbers are written with ("_" here).
    #[test]
    fn every_kind_of_space_counts_like_the_plain_one() {
        const LOGIN: &str = "Your Harbor login code";
        let mails = [
            ("Your login code is_482_913. It expires in 10 minutes.", Some("482913")),
            ("Your login code is_4829_1377. It expires in 10 minutes.", Some("48291377")),
            ("Your login code is 4829-1377._It expires in 10 minutes.", Some("48291377")),
            ("Questions about your verification code? Support:_555_010_4829", None),
            ("If the code doesn't work, reach us on_+49_30_4829137.", None),
            ("If the code doesn't work, reach us on 4829137_30_49.", None),
            ("The code brings 4829_% more.", None),
            ("The code now runs for 250_000 people.", None),
            ("Your login code is 482_000. It expires in 10 minutes.", Some("482000")),
            ("Your login code is:\n\n482_000\n\nIt expires in 10 minutes.", Some("482000")),
            ("Your code is 482_000 points worth.", None),
            ("The code now runs for 1_250_300 people.", None),
            ("Your code for flat 1204: 482_913. It expires in 10 minutes.", Some("482913")),
            ("Your First Union Bank code: 4829. Account number 20_4518_33.", None),
        ];
        let calls = "you did not authorize this charge? call us: +49_30_482_913";
        for space in [' ', '\u{a0}', '\u{202f}', '\u{2003}', '\u{2009}', '\u{3000}'] {
            let with = |s: &str| s.replace('_', &space.to_string());
            for (mail, code) in mails {
                let text = with(mail);
                assert_eq!(written_code(LOGIN, &text).as_deref(), code, "{space:?} {mail}");
                assert_eq!(code_to_copy(LOGIN, &text, None).as_deref(), code, "{space:?} {mail}");
                assert_eq!(completed(LOGIN, &text, &text, None).as_deref(), code, "{space:?} {mail}");
            }
            // A preview that ends within the code or behind it.
            let whole = with("Your login code is 4829_1377. It expires in 10 minutes.");
            for preview in ["Your login code is 4829", "Your login code is 4829_", "Your login code is 4829_1377"] {
                assert_eq!(completed(LOGIN, &with(preview), &whole, None).as_deref(), Some("48291377"), "{space:?} {preview}");
            }
            assert!(undone_by_phone(&with(calls)), "{space:?}");
        }
        // Two lines are never one number.
        for line in ['\n', '\r', '\u{85}', '\u{2028}', '\u{2029}'] {
            assert_ne!(written_code(LOGIN, &format!("Your login code is 4829{line}1377 people use it.")).as_deref(), Some("48291377"), "{line:?}");
        }
    }

    #[test]
    fn a_number_alone_is_not_an_amount() {
        let s = source("Your order confirmation", None, "Total 3 items $12.50", None);
        let total = Total { kind: TotalKind::Receipt, amount: "$12.50".to_owned(), due: None, reference: None };
        assert_eq!(read(&s), Some(Glance::Total(total)));
        assert_eq!(read(&source("Your receipt", None, "Total items 3", None)), None);
        let s = source("Your order confirmation", None, "Total (3 items) $12.50", None);
        let total = Total { kind: TotalKind::Receipt, amount: "$12.50".to_owned(), due: None, reference: None };
        assert_eq!(read(&s), Some(Glance::Total(total)));
    }

    #[test]
    fn an_amount_out_of_range_is_not_read_from_its_tail() {
        assert_eq!(read(&source("Your order confirmation", None, "Total $10,000,000.01", None)), None);
        assert_eq!(read(&source("Your order confirmation", None, "Total USD 12,500,000.00", None)), None);
        let s = source("Your order confirmation", None, "Total $10,000,000.00", None);
        let total = Total { kind: TotalKind::Receipt, amount: "$10,000,000.00".to_owned(), due: None, reference: None };
        assert_eq!(read(&s), Some(Glance::Total(total)));
    }

    #[test]
    fn a_marked_up_track_action_links_a_parcel_read_from_the_words() {
        let html = r#"<script type="application/ld+json">{"@context":"https://schema.org","@type":"TrackAction","target":"https://shop.example/track/P123456789"}</script>"#;
        let s = source("Your order has shipped", Some("updates@shop.example"), "", Some(html));
        assert_eq!(read(&s), package(Some(Stage::Shipped), None, None, Some("https://shop.example/track/P123456789")));
    }

    #[test]
    fn read_for_triage_requires_authenticated_domain_for_json_ld_and_converts_to_hero_fact() {
        let html = r#"<script type="application/ld+json">{"@context":"http://schema.org","@type":"FlightReservation","reservationNumber":"K7Q2MX","reservationFor":{"@type":"Flight","flightNumber":"418","airline":{"@type":"Airline","name":"Northwind","iataCode":"NW"},"departureAirport":{"@type":"Airport","iataCode":"SFO"},"departureTime":"2026-12-02T09:30:00-08:00","arrivalAirport":{"@type":"Airport","iataCode":"JFK"},"arrivalTime":"2026-12-02T18:05:00-05:00"}}</script>"#;
        // Unauthenticated sender -> JSON-LD flight is NOT trusted for triage.
        let unauth = Source {
            subject: "Flight confirmation",
            from: Some("reservations@northwind.example"),
            text: "Booking details attached.",
            html: Some(html),
            authenticated: None,
            date_ms: DATE,
        };
        assert!(read_for_triage(&unauth).is_none());

        // Mismatched authenticated domain -> JSON-LD flight is NOT trusted for triage.
        let mismatch = Source { authenticated: Some("spoof.example"), ..unauth };
        assert!(read_for_triage(&mismatch).is_none());

        // Matching registrable authenticated domain -> JSON-LD flight accepted and converted!
        let authed = Source { authenticated: Some("mail.northwind.example"), ..unauth };
        let (g, from_ld) = read_for_triage(&authed).expect("authenticated flight");
        assert!(from_ld);
        let hero: inbox_api::HeroFact = g.into();
        assert_eq!(
            hero,
            inbox_api::HeroFact::Flight {
                number: "NW 418".into(),
                airline: Some("Northwind".into()),
                from: "SFO".into(),
                to: "JFK".into(),
                departs: Some(inbox_api::HeroWall { ms: at(2026, 12, 2, 9, 30), date_only: false }),
                arrives: Some(inbox_api::HeroWall { ms: at(2026, 12, 2, 18, 5), date_only: false }),
                confirmation: Some("K7Q2MX".into()),
                link: None,
            }
        );
    }

    #[test]
    fn common_sign_in_sentences_and_discounts() {
        // Explicit sign-in code phrases still match in glance.
        assert_eq!(code("Your Harbor login code", "Your sign-in code is 482917.").as_deref(), Some("482917"));
        assert_eq!(code_to_copy("Your Harbor login code", "Your sign-in code is 482917.", None).as_deref(), Some("482917"));
        // Every negative counter-example in COMMON_SENTENCES must be rejected.
        for &(subject, text, expected) in inbox_core::login_code::COMMON_SENTENCES {
            if expected.is_none() {
                assert_eq!(code(subject, text), None, "code: {subject} / {text}");
                assert_eq!(code_to_copy(subject, text, None), None, "code_to_copy: {subject} / {text}");
                assert_eq!(completed(subject, text, text, None), None, "completed: {subject} / {text}");
                assert_eq!(written_code(subject, text), None, "written_code: {subject} / {text}");
            }
        }
        // Promos, rewards, Wi-Fi, class, garage, building, recovery, phone numbers, permanent IDs,
        // two-code mails, delivery codes, replies/forwards, quoted lines, and dead/used codes must all be None.
        for (subject, text) in [
            ("20% off", "Use code HARBOR20 at checkout."),
            ("Save today", "Use HARBOR20 at checkout."),
            ("Enjoy $20 on us", "Use code SPRING25 for $20 off any item."),
            ("Enjoy $20 on us", "Use code HARBOR25 for $25 credit."),
            ("Your Harbor rewards code", "Log in and use code BONUS25 to claim $25 credit."),
            ("Log in to claim your reward", "Log in and use code BONUS25 to claim $25 credit."),
            ("Welcome to Harbor Wi-Fi", "Use code 482917 to connect to guest internet."),
            ("Join Biology 101", "Enter code BIO2026 to join the class."),
            ("Welcome to Pine Ridge", "482917 is your garage code."),
            ("Your building info", "482917 is your building access code."),
            ("Your Harbor backup", "482917 is your backup recovery code."),
            ("Your Harbor backup", "482917 is your backup recovery code. Keep it safe for when you sign in."),
            ("Need help?", "At 555-0199 is your Harbor code support line."),
            ("Security alert: New sign-in on Linux", "The verification code 482917 was used on a new device."),
            ("Your Harbor login code", "Your verification code 482917 was already used."),
            ("Your Harbor login code", "Your verification code 482917 has expired."),
            ("Fwd: Sign in to Harbor", "> Use 482 913 to sign in to Harbor."),
            ("Re: Your Harbor login code", "Your login code is 482917."),
            ("Fwd: Your Harbor login code", "Your login code is 482917."),
            ("Your Harbor login code", "> Your login code is 482917."),
            ("Sign in to Harbor", "Your student ID is 482913. Use 482913 to sign in to Harbor."),
            ("Sign in to Harbor", "Your member ID is 482913. Use code 482913 to sign in."),
            ("Sign in to Harbor", "Use 482913 to sign in to Harbor. Or enter 918274."),
            ("Sign in to Harbor", "Your verification code is 482913.\nCode 2: 918274"),
            ("Sign in failed", "Status code A: 482917"),
            ("Sign in failed", "Reason code 2: 482917"),
            ("Your hotel check-in", "Room code 2: 482917"),
            ("Confirm your delivery", "Enter 482913 to verify your identity with the driver."),
        ] {
            assert_eq!(code(subject, text), None, "code: {subject} / {text}");
            assert_eq!(code_to_copy(subject, text, None), None, "code_to_copy: {subject} / {text}");
            assert_eq!(completed(subject, text, text, None), None, "completed: {subject} / {text}");
            assert_eq!(written_code(subject, text), None, "written_code: {subject} / {text}");
        }
    }
}
