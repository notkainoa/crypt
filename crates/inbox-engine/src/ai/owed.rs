//! What a bill asks for: the one amount its own words call that. A mail names many (what it all came
//! to, what an insurer paid, last month's, a late fee), and a card, a Pay button and a row that say
//! the wrong one are worse than none. So: an amount with a word for what's owed beside it, the only
//! one of its kind; else a bill's total, where nothing in the mail was taken off it.

use super::glance::{money_at, number_at, skip_spaces, word_at};

/// Names for what's owed, written before the amount or, in a sentence, after it.
#[rustfmt::skip]
const OWED: &[&str] = &[
    "amount due", "balance due", "total due", "payment due", "amount now due", "amount owed", "amount owing", "balance owed", "balance owing", "you owe", "your responsibility", "patient responsibility", "amount you owe", "you pay", "please pay", "pay this amount", "amount to pay", "total to pay", "left to pay", "balance to pay",
    "total payable", "amount payable", "is payable", "outstanding balance", "outstanding amount", "amount outstanding", "is outstanding", "balance", "remaining balance", "remaining amount", "is unpaid", "unpaid balance", "past due amount", "past-due amount", "past due", "is due", "are due", "due now", "due today", "due by", "due on", "due at",
    "zu zahlen", "zahlbetrag", "offener betrag", "offener saldo", "zu überweisen", "bitte überweisen sie", "fälliger betrag", "à payer", "montant dû", "solde dû", "reste à payer", "a pagar", "importe pendiente", "saldo pendiente", "da pagare", "importo dovuto", "saldo dovuto", "te betalen", "openstaand bedrag", "openstaand saldo",
    "att betala", "at betale", "å betale", "til betaling", "do zapłaty", "maksettava", "valor em dívida",
];
/// A bill's whole, which is what's owed only where nothing was taken off it.
#[rustfmt::skip]
const WHOLE: &[&str] = &[
    "invoice total", "total amount", "grand total", "total", "amount", "charge", "current charges", "new charges", "invoice amount", "fee", "price", "rechnungsbetrag", "gesamtbetrag", "gesamtsumme", "summe", "betrag", "montant total", "total ttc", "montant", "importe total", "importe", "importo totale", "totale", "importo", "totaalbedrag", "totaal",
    "bedrag", "totalt", "belopp", "summa", "samlet beløb", "beløb", "beløp", "razem", "kwota", "yhteensä", "summa", "valor total",
];
/// Beside an amount, these say it's another one: paid already, somebody else's, an older or a possible one.
#[rustfmt::skip]
const OTHER: &[&str] = &[
    "paid", "payments", "payment received", "received", "insurance", "insurer", "covered", "adjustment", "adjustments", "discount", "previous", "last", "prior", "opening", "minimum", "deposit", "refund", "refunded", "credit", "credited", "credits", "late", "if", "unless", "month", "monthly", "per", "from", "up", "save", "off", "subtotal", "sub-total",
    "estimated", "estimate", "available", "limit", "bezahlt", "gezahlt", "guthaben", "gutschrift", "mindestbetrag", "payé", "acompte", "avoir", "pagado", "abono", "pagato", "acconto", "betaald", "tegoed", "betalt", "betald", "zapłacono", "maksettu",
];
/// "Must be paid" is no payment made.
const STILL: &[&str] = &["to be paid", "be paid", "not paid", "not been paid", "unpaid", "nicht bezahlt", "zu bezahlen"];

#[derive(Clone, Debug, PartialEq)]
struct Money {
    at: usize,
    end: usize,
    shown: String,
    cents: i64,
    minus: bool,
}

/// The money written in a line, a zero among it.
fn money(line: &str, low: &str) -> Vec<Money> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < line.len() {
        if !line.is_char_boundary(i) {
            i += 1;
            continue;
        }
        let Some((end, amount)) = money_at(line, low, i) else {
            i += line[i..].chars().next().map_or(1, char::len_utf8);
            continue;
        };
        let minus = line[..i].trim_end().ends_with(['-', '\u{2212}']);
        let mut end = end.max(i + 1);
        match amount {
            Some(shown) => {
                let digits = shown.find(|c: char| c.is_ascii_digit()).unwrap_or(0);
                let value = number_at(&shown, digits).map_or(0.0, |(_, v)| v);
                #[allow(clippy::cast_possible_truncation, reason = "money_at holds an amount to ten million")]
                out.push(Money { at: i, end, shown, cents: (value * 100.0).round() as i64, minus });
            }
            // "$0.00" is no amount to money_at, and says that nothing is owed.
            None => {
                let sign = line[i..].chars().next().is_some_and(|c| matches!(c, '$' | '€' | '£' | '¥'));
                let from = skip_spaces(line, i + line[i..].chars().next().map_or(1, char::len_utf8));
                let zero = line[from.min(line.len())..].chars().take_while(|c| c.is_ascii_digit() || matches!(c, '.' | ',')).collect::<String>();
                if sign && zero.contains('0') && zero.chars().all(|c| !c.is_ascii_digit() || c == '0') {
                    end = end.max(from + zero.len());
                    out.push(Money { at: i, end, shown: String::new(), cents: 0, minus });
                }
            }
        }
        i = end;
    }
    out
}

/// A line's sentences: a full stop with a space after it ends one, never the point in "$2,914.33".
fn sentences(line: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut from = 0;
    for (i, c) in line.char_indices() {
        if matches!(c, '.' | '!' | '?' | ';') && line[i + c.len_utf8()..].starts_with(char::is_whitespace) {
            out.push(&line[from..i]);
            from = i + c.len_utf8();
        }
    }
    out.push(&line[from..]);
    out
}

fn places(low: &str, words: &[&str]) -> Vec<(usize, usize)> {
    let mut out: Vec<(usize, usize)> = words.iter().flat_map(|w| low.match_indices(w).filter(|(i, w)| word_at(low, *i, w.len())).map(|(i, w)| (i, i + w.len()))).collect();
    out.sort_unstable();
    out
}

/// Precomputed `OTHER` phrase spans for a sentence, with `STILL` phrases masked in place so byte
/// offsets match `low`.
fn other_spans(low: &str) -> Vec<(usize, usize)> {
    let mut clean = low.to_owned();
    for s in STILL {
        if clean.contains(s) {
            let pad = " ".repeat(s.len());
            clean = clean.replace(s, &pad);
        }
    }
    places(&clean, OTHER)
}

fn other(low: &str) -> bool {
    !other_spans(low).is_empty()
}

fn has_other(spans: &[(usize, usize)], start: usize, end: usize) -> bool {
    let k = spans.partition_point(|&(s, _)| s < start);
    spans[k..].iter().take_while(|&&(s, _)| s < end).any(|&(_, e)| e <= end)
}

/// The amounts named by these words: after the word on its line, on the next line where that's an
/// amount alone, or before it in its sentence ("Rent of $89.00 is due").
fn named(lines: &[&str], words: &[&str], before: bool) -> Vec<Money> {
    let mut out = Vec::new();
    for (n, line) in lines.iter().enumerate() {
        for said in sentences(line) {
            let low = said.to_ascii_lowercase();
            let there = money(said, &low);
            let hits = places(&low, words);
            if hits.is_empty() {
                continue;
            }
            let others = other_spans(&low);
            for (from, to) in hits {
                // Another money's words up to the name, and from it to the amount, aren't its own.
                let prev_idx = there.partition_point(|m| m.end <= from);
                let prev = prev_idx.checked_sub(1).map(|k| &there[k]);
                let start = prev.map_or(0, |m| m.end);
                if has_other(&others, start, to) {
                    continue;
                }
                let next_idx = there.partition_point(|m| m.at < to);
                if let Some(m) = there.get(next_idx) {
                    if !m.minus && !has_other(&others, to, m.at) {
                        out.push(m.clone());
                    }
                } else if before && let Some(m) = prev {
                    let own = prev_idx.checked_sub(2).map_or(0, |k| there[k].end);
                    if !m.minus && !has_other(&others, own, from) {
                        out.push(m.clone());
                    }
                } else if there.is_empty()
                    && said.trim_end().len() - to.min(said.trim_end().len()) <= 2
                    && let Some(next) = lines[n + 1..].iter().find(|l| !l.trim().is_empty())
                {
                    let low = next.to_ascii_lowercase();
                    if let [m] = money(next, &low).as_slice()
                        && next[..m.at].trim().is_empty()
                        && next[m.end..].trim().is_empty()
                    {
                        out.push(m.clone());
                    }
                }
            }
        }
    }
    out
}

/// How a mail says that nobody has to pay it.
#[rustfmt::skip]
const ITSELF: &[&str] = &[
    "on autopay", "on auto-pay", "on auto pay", "enrolled in autopay", "enrolled in auto pay", "enrolled in auto-pay", "enrolled in automatic", "autopay is on", "autopay will", "autopay date", "autopay has", "auto pay will", "auto-pay will", "autopay is scheduled", "automatic payment is scheduled", "automatic payment will", "by direct debit",
    "charged automatically", "taken automatically", "paid automatically", "debited automatically", "withdrawn automatically", "collected automatically", "deducted automatically", "automatically charge", "automatically be charged", "automatically be taken", "automatically debit", "automatically be debited", "automatically withdraw", "automatically be withdrawn", "automatically deduct", "automatically be paid", "payment: automatically",
    "per lastschrift", "wird abgebucht", "abgebucht", "buchen wir", "sera prélevé", "prélèvement automatique", "par prélèvement", "se cargará", "le cargaremos", "verrà addebitato", "wordt automatisch", "automatisch afgeschreven", "autogiro",
];
/// In the same sentence, these say it isn't so, or only could be.
#[rustfmt::skip]
const OFFERED: &[&str] = &[
    "not", "won't", "isn't", "aren't", "wasn't", "can't", "cannot", "couldn't", "no", "off", "if", "unless", "normally", "usually", "enroll", "enrol", "sign", "signing", "setup", "set", "turn", "switch", "want", "could", "would", "save", "try", "declined", "failed", "returned", "nicht", "kein", "keine", "können", "pas", "pouvez", "puede", "non", "niet",
];

/// Whether the mail says its bill is paid by itself: AutoPay, a direct debit. An amount in large type
/// or a Pay button there has it paid twice. One that's off, or that didn't go through, is still owed.
pub fn pays_itself(text: &str) -> bool {
    let low = text.to_lowercase().replace('\u{2019}', "'");
    if ["was declined", "been declined", "couldn't process", "could not process", "unable to process", "didn't go through", "did not go through", "payment failed", "was returned", "need a current card", "devuelto", "zurückgebucht"].iter().any(|w| low.contains(w)) {
        return false;
    }
    let mut says = false;
    for line in low.lines() {
        // "AutoPay | On", "AUTOPAY: OFF": a line that only states it settles it.
        let compact = line.trim_start_matches(|c: char| !c.is_alphanumeric());
        if let Some(rest) = ["autopay", "auto pay", "auto-pay", "automatic payment", "automatic payments", "direct debit"].iter().find_map(|w| compact.strip_prefix(w)) {
            match rest.split(|c: char| !c.is_alphanumeric()).find(|w| !w.is_empty()) {
                Some("off" | "no" | "none" | "inactive") => return false,
                Some("on" | "yes" | "active") if rest.starts_with(|c: char| !c.is_alphanumeric()) => {
                    says = true;
                    continue;
                }
                _ => {}
            }
        }
        for said in sentences(line) {
            if !places(said, ITSELF).is_empty() && !said.split(|c: char| !(c.is_alphanumeric() || c == '\'')).any(|w| OFFERED.contains(&w)) {
                says = true;
            }
        }
    }
    says
}

/// Words that say an invoice or bill was cancelled or voided.
const CANCELLED_STATUS: &[&str] = &[
    "cancelled", "canceled", "voided", "void",
    "storniert", "annulé", "annulée", "anulado", "anulada", "annullato", "geannuleerd",
];
/// Nouns naming the bill itself, so a cancelled subscription or autopay payment doesn't hide an open bill.
const CANCELLED_NOUNS: &[&str] = &[
    "invoice", "bill", "statement", "charge",
    "rechnung", "facture", "factura", "fattura", "factuur",
];
/// Phrases that mean an invoice is no longer owed on their own.
const CANCELLED_PHRASES: &[&str] = &[
    "no longer due", "no longer owed", "nothing is owed", "nothing owed",
    "written off",
    "status: cancelled", "status: canceled", "status: void", "status: voided",
    "marked void", "marked as void", "marked cancelled", "marked canceled",
    "marked as cancelled", "marked as canceled",
];
/// Explicit "do not pay <this bill>" phrasing, still guarded against trailing conditionals.
const DO_NOT_PAY_BILL: &[&str] = &[
    "do not pay this invoice", "do not pay this bill", "do not pay this statement",
    "do not pay this amount", "do not pay this balance", "do not pay this charge",
    "don't pay this invoice", "don't pay this bill", "don't pay this statement",
    "don't pay this amount", "don't pay this balance", "don't pay this charge",
];
/// Bare "do not pay" / "don't pay", only counted when nothing follows it in its sentence.
const DO_NOT_PAY_BARE: &[&str] = &["do not pay", "don't pay"];
/// Words after "do not pay ..." in the same sentence that turn it into a conditional or payment-method note.
const DO_NOT_PAY_AFTER: &[&str] = &[
    "if", "unless", "until", "when", "where", "already", "again",
    "cash", "check", "cheque", "card", "by", "via", "with", "in", "to", "at", "through", "online",
    "late", "more", "extra", "twice", "duplicate", "before", "after", "autopay", "auto-pay", "auto pay", "automatic",
];
/// Words before a cancel or void notice that mark a warning, condition or an older invoice.
const CANCELLED_NOT: &[&str] = &[
    "will", "would", "may", "might", "could", "can", "if", "unless", "until", "before",
    "avoid", "prevent", "or", "not", "never", "already", "previous", "prior", "old", "earlier", "former",
];
/// Subject words that mean a cancelled/voided notice is about something other than the bill itself.
const CANCELLED_OTHER_SUBJECT: &[&str] = &[
    "subscription", "membership", "plan", "service", "order", "appointment", "reservation", "booking", "flight",
    "payment", "autopay", "auto-pay", "check", "cheque",
];

/// Whether a bill's subject or text says it has been cancelled or voided.
pub(crate) fn is_cancelled(subject: &str, text: &str) -> bool {
    let lines = std::iter::once((true, subject.trim())).chain(text.lines().map(|l| (false, l.trim())));
    for (is_subject, line) in lines {
        for said in sentences(line) {
            let low = said.to_lowercase().replace('\u{2019}', "'");
            let phrase_hits = places(&low, CANCELLED_PHRASES);
            let dnp_bare_hits = places(&low, DO_NOT_PAY_BARE);
            let status_hits = places(&low, CANCELLED_STATUS);
            if phrase_hits.is_empty() && dnp_bare_hits.is_empty() && status_hits.is_empty() {
                continue;
            }
            // Precompute once per sentence so every hit check below is O(1).
            let first_hedge_end = places(&low, CANCELLED_NOT).into_iter().map(|(_, e)| e).min();
            let hedged_before = |at: usize| first_hedge_end.is_some_and(|e| e <= at);
            if phrase_hits.iter().any(|&(at, _)| !hedged_before(at)) {
                return true;
            }
            if !dnp_bare_hits.is_empty() {
                let dnp_bill_hits = places(&low, DO_NOT_PAY_BILL);
                if !dnp_bill_hits.is_empty() {
                    let last_after = places(&low, DO_NOT_PAY_AFTER).into_iter().map(|(s, _)| s).max();
                    if dnp_bill_hits.iter().any(|&(at, end)| !hedged_before(at) && !last_after.is_some_and(|s| s >= end)) {
                        return true;
                    }
                }
                let last_alnum = low.rfind(char::is_alphanumeric);
                if dnp_bare_hits.iter().any(|&(at, end)| !hedged_before(at) && last_alnum.is_none_or(|p| p < end)) {
                    return true;
                }
            }
            if status_hits.is_empty() {
                continue;
            }
            let has_noun = !places(&low, CANCELLED_NOUNS).is_empty();
            let standalone = low.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).count() == 1;
            let subject_only_bill = is_subject && places(&low, CANCELLED_OTHER_SUBJECT).is_empty();
            if (has_noun || standalone || subject_only_bill) && status_hits.iter().any(|&(at, _)| !hedged_before(at)) {
                return true;
            }
        }
    }
    false
}

/// What a bill's text asks for, or None where it can't be told for certain.
pub(crate) fn to_pay(subject: &str, text: &str) -> Option<String> {
    if is_cancelled(subject, text) {
        return None;
    }
    to_pay_uncancelled(subject, text)
}

/// `to_pay` when the caller has already verified `!is_cancelled(subject, text)`.
pub(crate) fn to_pay_uncancelled(subject: &str, text: &str) -> Option<String> {
    let lines: Vec<&str> = std::iter::once(subject).chain(text.lines()).map(str::trim).collect();
    let owed = named(&lines, OWED, true);
    // The word it's owed by, and nothing: "Past due: $0.00" alone is only the older part of it.
    let nothing = lines.iter().any(|l| {
        let low = l.to_ascii_lowercase();
        places(&low, &["past due", "past-due"]).is_empty() && named(&[l], OWED, false).iter().any(|m| m.cents == 0)
    });
    if nothing {
        return None;
    }
    let one = |found: &[Money]| {
        let mut real = found.iter().filter(|m| m.cents > 0);
        let first = real.next()?;
        real.all(|m| m.cents == first.cents).then(|| first.shown.clone())
    };
    if owed.iter().any(|m| m.cents > 0) {
        return one(&owed);
    }
    // Something was taken off, or put towards it: the whole isn't what's left.
    let less = lines.iter().any(|l| {
        let low = l.to_ascii_lowercase();
        money(l, &low).iter().any(|m| m.minus) || !places(&low, &["deposit", "insurance", "less", "credit", "credits", "payments", "prepaid", "anzahlung", "acompte", "anticipo", "acconto"]).is_empty() && !money(l, &low).is_empty()
    });
    if less {
        return None;
    }
    one(&named(&lines, WHOLE, false))
}

/// Right before an amount, these ask for it by themselves.
#[rustfmt::skip]
const PAY: &[&str] = &["pay", "please pay", "pay us", "pay me", "send", "send me", "send us", "transfer", "you owe", "you owe me", "owe me", "owe us", "left for you is", "your share is", "your part is", "past due amount", "à régler", "à verser", "zu begleichen", "te voldoen", "por pagar", "da saldare"];
/// These only name it, and count where the mail asks for money in other words.
const COMES_TO: &[&str] = &["is", "are", "it's", "that's", "came to", "comes to", "come to", "makes", "charge", "dues", "fare", "macht", "sind", "c'est", "sont", "son"];
/// Between those and the amount.
const FILLS: &[&str] = &["now", "just", "only", "still", "the", "all", "a", "total", "of", "about", "exactly", "me", "us", "rest"];
/// How people ask for money, wherever they name it.
#[rustfmt::skip]
const ASKS: &[&str] = &[
    "pay", "payable", "payment", "send it", "send me", "bring it", "cash", "check", "checks", "cheque", "transfer", "venmo", "i need", "we need", "need them by", "need it by", "appreciate it by", "settle", "owe", "due", "überweisen", "überweisung", "virement", "espèces", "transferencia", "efectivo", "overmaken",
];
/// It's paid, or somebody sells something: no amount in it is asked for.
#[rustfmt::skip]
const NOT_ASKED: &[&str] = &[
    "thank you for your payment", "thanks for your payment", "received your payment", "paid in full", "payment received", "nothing to pay", "nothing is due", "no payment", "you paid", "was charged", "were charged", "we charged", "we've charged", "has been charged", "refund", "refunded", "will be debited", "passcode", "your order", "unsubscribe", "% off", "shop now", "book now", "sale", "offer",
];

/// What a mail clearly asks for, for a sentence about it: what a bill does (`to_pay`), or what
/// somebody asks for in their own words ("the four lessons, so it's $160, could you send it"). A card
/// or a Pay button takes only the first.
pub(super) fn asked(subject: &str, text: &str) -> Option<String> {
    // "47,60 €": read as its code, said as it's written.
    let mut coded = String::with_capacity(text.len());
    for (i, c) in text.char_indices() {
        let before = text[..i].trim_end_matches([' ', '\u{a0}', '\u{202f}']);
        if c == '€' && before.ends_with(|c: char| c.is_ascii_digit()) && !text[i + c.len_utf8()..].starts_with(|c: char| c.is_alphanumeric()) {
            coded.truncate(coded.trim_end_matches([' ', '\u{a0}', '\u{202f}']).len());
            coded.push_str(" EUR");
        } else {
            coded.push(c);
        }
    }
    let owed = asked_in(subject, &coded)?;
    if text.contains(&owed) {
        return Some(owed);
    }
    let number = owed.trim_end_matches(" EUR");
    let at = text.match_indices(number).find_map(|(i, _)| {
        let rest = &text[i + number.len()..];
        rest.trim_start_matches([' ', '\u{a0}', '\u{202f}']).starts_with('€').then(|| i + text[i..].find('€').unwrap_or(0) + '€'.len_utf8()).map(|end| text[i..end].to_owned())
    });
    Some(at.unwrap_or(owed))
}

fn asked_in(subject: &str, text: &str) -> Option<String> {
    if is_cancelled(subject, text) {
        return None;
    }
    if let Some(owed) = to_pay_uncancelled(subject, text) {
        return Some(owed);
    }
    // "Charge ........ $30.00": the dots lead to the amount, they end no sentence.
    let has_dots = text.contains("...");
    let plain: std::borrow::Cow<'_, str> = if has_dots {
        let mut s = String::with_capacity(text.len());
        for (i, run) in text.split("...").enumerate() {
            if i > 0 {
                s.push(' ');
            }
            s.push_str(if i > 0 { run.trim_start_matches('.') } else { run });
        }
        std::borrow::Cow::Owned(s)
    } else {
        std::borrow::Cow::Borrowed(text)
    };
    let lines: Vec<&str> = plain.lines().map(str::trim).collect();
    let low = plain.to_lowercase().replace('\u{2019}', "'");
    if lines.iter().any(|l| named(&[l], OWED, false).iter().any(|m| m.cents == 0)) || NOT_ASKED.iter().any(|w| low.match_indices(w).any(|(i, w)| word_at(&low, i, w.len()) || w.starts_with('%'))) {
        return None;
    }
    if has_dots && let Some(owed) = to_pay_uncancelled(subject, &plain) {
        return Some(owed);
    }
    let (mut sure, mut loose) = (Vec::new(), Vec::new());
    for said in lines.iter().flat_map(|l| sentences(l)) {
        // (Same length: only the letters A to Z and this quote change.)
        let low = said.to_ascii_lowercase();
        let there = money(said, &low);
        if there.is_empty() {
            continue;
        }
        let may_be_end = places(&low, &["if", "unless", "can pay", "could pay", "may pay", "or pay", "either", "instead of", "not", "falls", "wenn", "si"])
            .into_iter()
            .map(|(_, end)| end)
            .min();
        for (n, m) in there.iter().enumerate() {
            let from = there[..n].last().map_or(0, |x| x.end);
            // Its own part of the sentence: "(last year $195)", "or $80 for juniors" are others.
            let own = low[from..m.at].rfind(['(', ',', ';', '\u{2013}', '\u{2014}']).map_or(from, |i| from + i);
            let own = own + low[own..].chars().next().filter(|c| !c.is_alphanumeric()).map_or(0, char::len_utf8);
            let part = low[own.min(m.at)..m.at].replace('\u{2019}', "'");
            let may_be = may_be_end.is_some_and(|end| end <= m.at);
            let after: String = low[m.end..].chars().take(24).collect();
            let another = !places(&after, &["late", "off", "deposit", "discount", "credit", "a month", "per month", "a week", "fee applies", "minimum", "or"]).first().is_none_or(|(at, _)| *at > 2);
            if m.minus || m.cents <= 0 || may_be || another || other(&part) && !part.contains("past due amount") {
                continue;
            }
            let mut words = part.trim_end_matches([' ', ':', '\t', '|', '\u{a0}']);
            while let Some(fill) = FILLS.iter().find(|f| words.ends_with(**f) && !words[..words.len() - f.len()].ends_with(char::is_alphanumeric)) {
                words = words[..words.len() - fill.len()].trim_end();
            }
            let ends = |list: &[&str]| list.iter().any(|w| words.ends_with(w) && !words[..words.len() - w.len()].ends_with(char::is_alphanumeric));
            if ends(PAY) {
                sure.push(m.clone());
            } else if ends(COMES_TO) {
                loose.push(m.clone());
            }
        }
    }
    let one = |found: &[Money]| found.first().filter(|f| found.iter().all(|m| m.cents == f.cents)).map(|f| f.shown.clone());
    if !sure.is_empty() {
        return one(&sure);
    }
    if compete(subject, text) || places(&low, ASKS).is_empty() {
        return None;
    }
    one(&loose)
}

/// Whether a mail names several amounts as what's owed: no sentence may pick one.
pub(super) fn compete(subject: &str, text: &str) -> bool {
    let lines: Vec<&str> = std::iter::once(subject).chain(text.lines()).map(str::trim).collect();
    let owed = named(&lines, OWED, true);
    let mut real = owed.iter().filter(|m| m.cents > 0);
    real.next().is_some_and(|first| real.any(|m| m.cents != first.cents))
}

/// Whether a mail that looks like a receipt still asks for another amount than `paid`: an order with
/// a balance to settle comes to more than what's shown as paid.
pub(super) fn asks_for_more(subject: &str, text: &str, paid: &str) -> bool {
    let lines: Vec<&str> = std::iter::once(subject).chain(text.lines()).map(str::trim).collect();
    let cents = money(paid, &paid.to_ascii_lowercase()).first().map(|m| m.cents);
    named(&lines, OWED, true).iter().any(|m| m.cents > 0 && Some(m.cents) != cents)
}

#[cfg(test)]
mod tests {
    use super::{asked, pays_itself, to_pay};

    #[test]
    fn a_bill_that_pays_itself_is_told_from_one_that_only_could() {
        for t in ["AutoPay | On - full statement balance", "You're enrolled in AutoPay, so there's nothing you need to do.", "AutoPay will pay your full statement balance on January 9, 2027.", "Your membership will renew by Direct Debit on 5 January.", "$64.99 will be charged automatically on December 18.", "Der Betrag wird am 5. Januar per Lastschrift eingezogen."] {
            assert!(pays_itself(t), "{t}");
        }
        for t in ["AUTOPAY: OFF", "AutoPay           Off\nSAVE $5 A MONTH WITH AUTOPAY", "You are not signed up for automatic payment.", "We don't store cards, so it won't be taken automatically.", "You're on autopay, so normally we would handle this, but we need a current card to try again.", "Your automatic payment of $64.99 was declined by your card issuer.", "Turn on AutoPay and it will be charged automatically.", "Amount due: $48.10 by January 4", "Ein SEPA-Lastschriftmandat liegt nicht vor, wir buchen den Betrag daher nicht ab.", "We refund you automatically."] {
            assert!(!pays_itself(t), "{t}");
        }
    }

    #[test]
    fn a_bill_says_what_is_owed_and_not_what_it_all_came_to() {
        for (text, owed) in [
            ("Total charges                    $41,206.00\nInsurance payments              -$29,884.17\nInsurance adjustments            -$8,407.50\nPatient payments                      $0.00\nYOUR RESPONSIBILITY               $2,914.33\nPlease pay by                     12/28/2026\nPlans are available from $50 a month.", "$2,914.33"),
            ("Previous balance            $121.40\nPayment received Nov 19    -$121.40\nElectricity                 $126.66\nAMOUNT DUE                  $143.87", "$143.87"),
            ("Labor, 5 hrs @ $95           $475\nFlashing, sealant, shingles   $165\nTotal                         $640\nTerms are two weeks.", "$640"),
            ("Amount            $385.00\nA refund of $611 should follow.", "$385.00"),
            ("Your rent for November and December is unpaid in the amount of $3,150.00.", "$3,150.00"),
            ("Rent of $89.00 is due on the 1st.\nJan 6 onward - $20 late fee added", "$89.00"),
            ("Amount due:\n€1.204,00\nMinimum payment due: €35,00", "€1.204,00"),
            ("Rechnungsbetrag: 96,00 EUR\nBereits gezahlt: 40,00 EUR\nZu zahlen: 56,00 EUR", "56,00 EUR"),
        ] {
            assert_eq!(to_pay("Your statement", text).as_deref(), Some(owed), "{text}");
        }
    }

    #[test]
    fn what_somebody_asks_for_in_their_own_words_can_be_said() {
        for (text, said) in [
            ("Three lessons in January, so it's $135. Could you send it before Sunday?", "$135"),
            ("Your share is £22 for the present, whenever suits.", "£22"),
            ("Spring dues are $90 (last year $85). Cash or check, please.", "$90"),
            ("The chair came to $60 in the end, not $75. Cash is fine.", "$60"),
            ("Charge ................ $18.00\nPayable on or before ... January 9, 2027", "$18.00"),
            ("Montant à régler: 31,20 €\nÉchéance: 09/01/2027", "31,20 €"),
            ("Past due amount: $25.00\nAccount balance: $410.00\nPay $25.00 by January 9.", "$25.00"),
        ] {
            assert_eq!(asked("A note", text).as_deref(), Some(said), "{text}");
        }
        for text in [
            "Amount due: $40.00\nAmount due on the other account: $75.00",
            "It is $20 or $35 with lunch. Pay at the door.",
            "If it's still open on Friday it's $90. Please pay in time.",
            "Tickets are $40. Offer ends Sunday, pay by card.",
            "The chair came to $60. Thanks for your payment!",
            "The house down the road is $400,000 now.",
        ] {
            assert_eq!(asked("A note", text), None, "{text}");
        }
    }

    #[test]
    fn where_it_cant_be_told_nothing_is_said() {
        for text in [
            "Amount due by 12/29/2026          $0.00\nCredit carried to January        $52.77",
            "Total                                          $7,240.00\nLess deposit received December 1              -$1,000.00",
            "Total charges $900.00\nPaid by insurance $700.00",
            "Amount due: $40.00\nAmount due on the other account: $75.00",
            "If we receive payment by 28 December you need pay only £35.00. The penalty may be increased to £105.00.",
            "Your bill is ready to view online.",
            "Invoice cancelled, original amount due $84.20",
            "This invoice has been voided. Amount due: $84.20",
            "Status: Void\nAmount due: $84.20",
            "Invoice #7 is no longer due. Total: $84.20",
        ] {
            assert_eq!(to_pay("Your statement", text), None, "{text}");
        }
        assert_eq!(to_pay("Invoice INV-7 cancelled", "Original amount due: $84.20"), None);
        assert_eq!(to_pay("Void invoice #7", "Amount due: $84.20"), None);
        // Conditional warnings and prior-invoice notes still leave an open bill owed.
        assert_eq!(to_pay("Your electric bill", "Amount due: $84.20. Pay by Dec 31 or your service will be cancelled.").as_deref(), Some("$84.20"));
        assert_eq!(to_pay("Your subscription was cancelled", "Final invoice: Amount due $14.00").as_deref(), Some("$14.00"));
        assert_eq!(to_pay("Your updated invoice", "Your previous invoice was cancelled. Amount due: $84.20.").as_deref(), Some("$84.20"));
        assert_eq!(to_pay("Your electric bill", "Amount due: $84.20. If you already paid, do not pay again.").as_deref(), Some("$84.20"));
        // Cancelled autopay, voided-check instructions, and conditional do-not-pay footers stay open.
        for (subject, text) in [
            ("Your electric bill", "Your automatic payment was cancelled. Amount due: $84.20."),
            ("Your automatic payment was cancelled", "Amount due: $84.20."),
            ("Your electric bill", "Your scheduled payment was canceled. Balance due: $84.20."),
            ("Your electric bill", "Amount due: $84.20.\nVoid where prohibited."),
            ("Your electric bill", "Amount due: $84.20.\nAttach a voided check for ACH setup."),
            ("Your electric bill", "Amount due: $84.20.\nVoided check"),
            ("Your electric bill", "Amount due: $84.20.\nPlease do not pay if you have already sent payment."),
            ("Your electric bill", "Amount due: $84.20.\nDo not pay if enrolled in AutoPay."),
            ("Your electric bill", "Amount due: $84.20.\nDo not pay cash; pay online."),
            ("Your electric bill", "Amount due: $84.20.\nDo not pay by phone."),
            ("Your electric bill", "Amount due: $84.20.\nDo not pay this invoice if you have already paid."),
        ] {
            assert_eq!(to_pay(subject, text).as_deref(), Some("$84.20"), "{subject} | {text}");
        }
        // Explicit bill-void phrasing still suppresses the bill.
        for text in [
            "Do not pay this invoice.\nAmount due: $84.20",
            "This is not a bill. Do not pay.\nAmount due: $84.20",
            "VOID\nAmount due: $84.20",
            "Invoice #7 has been written off. Amount due: $84.20",
        ] {
            assert_eq!(to_pay("Your statement", text), None, "{text}");
        }
    }

    #[test]
    fn is_cancelled_stays_linear_on_large_single_sentence() {
        let void_run = format!("not {}", "void ".repeat(12_800));
        let dnp_run = format!("{}if you already paid", "do not pay ".repeat(6_000));
        let start = std::time::Instant::now();
        assert!(!super::is_cancelled("Your statement", &void_run));
        assert!(!super::is_cancelled("Your statement", &dnp_run));
        assert!(start.elapsed() < std::time::Duration::from_secs(1), "took {:?}", start.elapsed());
    }
}
