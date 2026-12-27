//! The login code of an email, where it's certain enough to stand on a card over other apps or on a
//! lock screen: fixed rules, no AI. No code is always better than a wrong one.
//!
//! A code is read only from whole sentences of a closed list ([`LANGS`]), in the languages whose words
//! for other codes are listed too:
//! 1. `PHRASE [PURPOSE] (is | : | =) CODE`, or `(Enter | Use) PHRASE CODE`.
//! 2. The same up to the end of a line, and the code alone on the next one.
//! 3. `CODE is your [NAME] PHRASE`, at the start of a paragraph or of the subject.
//!
//! What a PURPOSE may be is a list too: signing in, and where and how soon. So it is in the sentences beside
//! the code's ("Use it to reset your password") and in the subject.
//!
//! Any other word in between and there is no code: nothing here lists what must not stand there. A NAME
//! is only the sender's whole name or their domain's. And there is no code at all
//! - from a sender who isn't proven, in replies and forwards;
//! - where it is to be typed in on a device or at an address for one, or compared with one, or where it
//!   pairs, links or lets one in: that would sign somebody else's in;
//! - where any sentence speaks of paying, a password, turning off, closing, booking and their like, but
//!   after a "not" ("if this wasn't you, change your password");
//! - where a word for a TV, a door, a parcel, a voucher, a backup and their like stands anywhere;
//! - where any other number stands alone on a line or after a word for a code, or where the text and the
//!   HTML don't both hold this one;
//! - from a phrase that other things have too ("one-time code", "security code") in a mail that doesn't
//!   speak of signing in.
//!
//! A device code is never offered: whoever types one signs in the device of whoever asked for it.
//!
//! The caller asks only once the whole email is here (never of a preview, which can end inside a number).

use std::collections::BTreeSet;

/// The longest text, HTML and subject read. A longer email has no code: what isn't read could matter.
const BODY_MAX: usize = 16 * 1024;
const HTML_MAX: usize = 256 * 1024;
const SUBJECT_MAX: usize = 256;

/// What `popup_code` inspects for a newly arrived message.
#[derive(Clone, Copy, Debug, Default)]
pub struct Input<'a> {
    pub subject: &'a str,
    pub text: &'a str,
    pub html: Option<&'a str>,
    pub impostor: bool,
    pub from_name: Option<&'a str>,
    pub from_addr: Option<&'a str>,
    pub authenticated_domain: Option<&'a str>,
}

/// Shared list of common sign-in sentences and discount/trap counter-examples (`(subject, body, expected)`),
/// tested against the login-code card, the Copy button, and the sign-in notification so they stay aligned.
#[doc(hidden)]
pub const COMMON_SENTENCES: &[(&str, &str, Option<&str>)] = &[
    ("Sign in to Harbor", "Use 482 913 to sign in to Harbor.", Some("482913")),
    ("Sign in to Harbor", "Use code 482917 to sign in.", Some("482917")),
    ("Sign in to Harbor", "Use 482917 to sign in.", Some("482917")),
    ("Sign in to Harbor", "Enter code 482917 to sign in.", Some("482917")),
    ("Sign in to Harbor", "Enter 482917 on the sign-in page.", Some("482917")),
    ("Sign in to Harbor", "Please use verification code 482917 to sign in to Harbor.", Some("482917")),
    ("482917 is your Harbor code", "Use 482917 to sign in to Harbor.", Some("482917")),
    ("Your Harbor login code", "Your sign-in code is 482917.", Some("482917")),
    // Discount codes and permanent IDs must never become sign-in codes.
    ("20% off at Harbor", "Use HARBOR20 at checkout.", None),
    ("20% off at Harbor", "Use code HARBOR20 at checkout.", None),
    ("Your exclusive member code", "Log in and enter your code: 482910 at checkout for 15% off.", None),
    ("Sign in to Harbor", "Your member ID is 482913. Use 482913 to sign in to Harbor.", None),
    ("Your Harbor login details", "Your customer number is 849201. Use 849201 to log in.", None),
];

/// Whether a mail's subject and first words speak of a code at all, in the languages these rules read:
/// only then is its whole text read for one. A necessary condition, never the rule itself.
pub fn may_hold(subject: &str, preview: &str) -> bool {
    let low = format!("{subject} {preview}").to_lowercase();
    ["code", "código", "codigo", "codice", "passwort", "password", "anmeld", "connexion", "sesión", "sesion", "accedere"].iter().any(|w| low.contains(w)) || has_word(&low, "otp")
}

/// The login code to offer: digits without their separators, or five to seven capitals and digits.
///
/// Anybody can send the mail read here, on a thread the whole inbox waits for: should a rule ever
/// panic on it, that mail has no code, and nothing more comes of it.
pub fn popup_code(input: &Input<'_>) -> Option<String> {
    crate::caught::caught(|| read_code(input)).flatten()
}

fn read_code(input: &Input<'_>) -> Option<String> {
    let domain = proven_domain(input.from_addr, input.authenticated_domain).filter(|_| !input.impostor)?;
    if input.subject.len() > SUBJECT_MAX || input.text.len() > BODY_MAX || input.html.is_some_and(|h| h.len() > HTML_MAX) {
        return None;
    }
    let names = names_of(input.from_name.unwrap_or_default(), &domain);
    let subject = tidy(input.subject).replace('\n', " ");
    let text = tidy(input.text);
    let html = tidy(&input.html.map(extract_visible_text).unwrap_or_default());
    if html.len() > BODY_MAX || is_answer(&subject, &names) || subject.contains(['?', '？']) || input.html.is_some_and(quotes) || [&text, &html].iter().any(|t| quotes_mail(t)) {
        return None;
    }
    let about = subject.to_lowercase();
    let whole = format!("{about} {text} {html}").replace('\n', " ").to_lowercase();
    let speaks = speaks_of_signing_in(&about);
    let strict_login_subject = is_strict_login_subject(&about);
    let body_speaks = speaks_of_signing_in(&whole);
    let calls_it = LANGS.iter().any(|l| l.calls_it(&about));
    let named = speaks || LANGS.iter().any(|l| l.shared.iter().any(|p| has_word(&about, p))) || body_speaks;
    if !named || vetoed(&whole, VETO) || vetoed(&about, VETO_NEAR) || ANYWHERE.iter().any(|w| whole.contains(w)) || for_a_device(&[&subject, &text, &html]) || [&subject, &text, &html].iter().any(|b| sentences(b).iter().any(|s| for_another_thing(&without_names(s, &names)))) || addresses_a_device(&whole, input.html) {
        return None;
    }
    let has_perm_id = has_permanent_id(&whole);
    let bodies = [&subject, &text, &html];
    let mut found = BTreeSet::new();
    let mut beside = false;
    let mut used_bare = false;
    for (which, body) in bodies.into_iter().enumerate() {
        let lines = Line::all(body);
        for (n, line) in lines.iter().enumerate() {
            for lang in LANGS {
                let reader = Reader { line, next: lines.get(n + 1), lang, names: &names, speaks: speaks || line.speaks, told: false, about: speaks, strict_login_subject, is_subject: which == 0, calls_it, has_perm_id };
                // "Enter it on the login page to finish signing in." under it says what it's for.
                let told = reader.next.is_some_and(|next| next.speaks && Reader { line: next, ..reader }.tells_to_sign_in());
                let before = found.len();
                Reader { speaks: reader.speaks || told, told, ..reader }.read(&mut found, &mut used_bare);
                // The line it was read in, the one with the number, and those beside them.
                if found.len() > before {
                    beside |= lines[n.saturating_sub(1)..lines.len().min(n + 3)].iter().any(|line| LANGS.iter().any(|lang| Reader { line, lang, ..reader }.aims_elsewhere()));
                }
            }
        }
    }
    // One only, and one to offer: `None` stands for a number in a code's place that is none.
    let code = found.pop_first().filter(|_| found.is_empty() && !beside).flatten()?;
    if used_bare && is_labeled_as_other(&bodies, &code) {
        return None;
    }
    // In the text and the HTML alike, or in the subject alone.
    let held: BTreeSet<bool> = bodies[1..].iter().filter(|b| !b.is_empty()).map(|b| bare(b).contains(&code.to_lowercase())).collect();
    let another = bodies.iter().any(|body| Line::all(body).iter().any(|line| line.has_another(&code)));
    // In the subject alone, no other number may stand in either, nor an SMS/inquiry notice without the code.
    let body_low = format!("{text} {html}").replace('\n', " ").to_lowercase();
    let sms_or_inquiry = ["sent by sms", "via sms", "per sms", "par sms", "por sms", "received your inquiry", "received your request", "in the app"].iter().any(|w| body_low.contains(w));
    let alone = !held.contains(&true) && (bodies[1..].iter().any(|b| has_a_number(b)) || sms_or_inquiry);
    (!another && !alone && held.len() < 2).then_some(code)
}

/// Whether a line in lower case speaks of signing in or verifying, in any language.
fn speaks_of_signing_in(low: &str) -> bool {
    LANGS.iter().any(|l| l.phrases.iter().chain(l.about).any(|w| has_word(low, w)))
}

/// Whether a subject strictly speaks of signing/logging in (not generic "confirm your email").
fn is_strict_login_subject(about: &str) -> bool {
    const STRICT: &[&str] = &[
        "sign in", "sign-in", "signing in", "log in", "login", "log-in", "logging in", "logging into",
        "anmeldung", "anmelden", "anzumelden", "einloggen",
        "connexion", "connecter",
        "iniciar sesión", "inicia sesión", "inicie sesión", "inicio de sesión",
        "accedere", "accedi", "l'accesso", "l’accesso",
        "entrar na conta", "entrar na sua conta", "fazer login",
    ];
    STRICT.iter().any(|w| has_word(about, w))
}

/// The sender's registrable domain, where the mail's server proved it.
fn proven_domain(from_addr: Option<&str>, authenticated: Option<&str>) -> Option<String> {
    let (_, domain) = from_addr?.trim().rsplit_once('@')?;
    let from = inbox_domain::registrable(domain)?;
    (inbox_domain::registrable(authenticated?.trim())? == from).then_some(from)
}

/// Generic words that are never a sender's distinctive brand name before bare "code".
const GENERIC_NAMES: &[&str] = &[
    "customer", "support", "support team", "customer support", "member", "service", "services", "billing", "account", "accounts", "security", "reference", "order", "orders", "team", "mail", "email", "admin", "info", "noreply",
    "no-reply", "login", "signin", "auth", "portal", "online", "bank", "club", "city", "town", "the", "your", "hello", "news", "shop", "store", "alert", "notice", "update", "updates", "help", "desk", "client", "user", "promo",
    "discount", "voucher", "coupon", "gift", "pickup", "parcel", "door", "gate", "locker", "meeting", "error", "sort", "branch", "swift",
];

/// What a sender may be called in a sentence: their whole name, their domain's label, or a
/// distinctive non-generic leading stem shared with the domain. In lower case.
fn names_of(name: &str, domain: &str) -> Vec<String> {
    let name = if name.len() <= 64 { name.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase() } else { String::new() };
    let domain = domain.split('.').next().unwrap_or_default().to_lowercase();
    // No sign that could stand for more than a name, and no number.
    let plain = |n: &String| n.chars().count() >= 3 && n.starts_with(char::is_alphabetic) && n.chars().all(|c| c.is_alphabetic() || matches!(c, ' ' | '-' | '&' | '.'));
    let mut out: Vec<String> = [name.clone(), domain.clone()].into_iter().filter(plain).collect();
    let distinct = |s: &str| s.chars().count() >= 4 && s.chars().all(char::is_alphabetic) && !GENERIC_NAMES.contains(&s);
    if let Some((stem, _)) = domain.split_once('-')
        && distinct(stem)
        && !out.iter().any(|x| x == stem)
    {
        out.push(stem.to_owned());
    }
    if let Some(first) = name.split_whitespace().next()
        && first.len() < name.len()
        && distinct(first)
        && domain.contains(first)
        && !out.iter().any(|x| x == first)
    {
        out.push(first.to_owned());
    }
    out
}

/// Permanent-identifier phrases that disqualify bare-verb sentences ("Your member ID is 482913. Use 482913 to sign in.").
const PERMANENT_IDS: &[&str] = &[
    "customer number", "member id", "member number", "account number", "account id", "user id", "login id", "client id", "client number", "subscriber id", "subscriber number", "policy number", "student id", "patient id",
    "employee id", "username", "user name", "kundennummer", "mitgliedsnummer", "kontonummer", "benutzername", "numéro client", "numero client", "identifiant", "número de cliente", "numero de cliente", "número de socio",
    "codice cliente", "numero cliente",
];

fn has_permanent_id(whole: &str) -> bool {
    PERMANENT_IDS.iter().any(|p| has_word(whole, p))
}

/// Whether `code` appears anywhere in the email right after a non-code label ("ID: 482913", "number is 482913").
fn is_labeled_as_other(bodies: &[&String], code: &str) -> bool {
    const LABELS: &[&str] = &["id", "number", "nr", "no", "nummer", "numéro", "número", "numero", "ref", "reference", "case", "order", "policy", "card", "badge", "ext", "extension", "pin"];
    let target = code.to_lowercase();
    bodies.iter().any(|body| {
        sentences(body).iter().any(|words| {
            words.iter().enumerate().any(|(i, w)| {
                if *w != target {
                    return false;
                }
                let prev = i.checked_sub(1).map(|j| words[j].as_str()).unwrap_or_default();
                let prev2 = i.checked_sub(2).map(|j| words[j].as_str()).unwrap_or_default();
                LABELS.contains(&prev) || (matches!(prev, "is" | "ist" | "lautet" | "est" | "es" | "è" | "é") && LABELS.contains(&prev2))
            })
        })
    })
}

fn bare(s: &str) -> String {
    s.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
}

/// "Re:", "AW :", "Re[2]:", "(External) Re:", "[Fwd: ...]", "转发:" in any language: one word and a colon,
/// unless it's the sender's name; or a quoted subject.
fn is_answer(subject: &str, names: &[String]) -> bool {
    let s = subject.trim_start();
    for (open, close) in [('[', ']'), ('(', ')')] {
        if let Some((inside, rest)) = s.strip_prefix(open).and_then(|r| r.split_once(close)) {
            return is_answer(inside, names) || is_answer(rest, names);
        }
    }
    let (word, mut rest) = s.split_at(s.find(|c: char| !c.is_alphabetic()).unwrap_or(s.len()));
    let low = word.to_lowercase();
    if ["important", "wichtig", "importante"].contains(&low.as_str()) || LANGS.iter().any(|l| l.phrases.iter().chain(l.shared).any(|p| *p == low)) {
        return false;
    }
    if let Some((_, after)) = rest.strip_prefix(['[', '(']).and_then(|r| r.split_once([']', ')'])) {
        rest = after;
    }
    s.starts_with('>') || (!word.is_empty() && rest.trim_start().starts_with([':', '：']) && !names.contains(&word.to_lowercase()))
}

fn quotes(html: &str) -> bool {
    let low = html.to_ascii_lowercase();
    ["<blockquote", "gmail_quote", "appendonsend", "divrplyfwdmsg"].iter().any(|w| low.contains(w))
}

/// Whether a text holds another mail: quoted lines, a forward's rule or its headers.
fn quotes_mail(text: &str) -> bool {
    const HEADERS: &[&str] = &["from:", "from :", "von:", "de:", "de :", "da:", "van:", "sent:", "gesendet:", "envoyé :", "enviado:", "inviato:"];
    text.lines().any(|l| {
        let low = l.to_lowercase();
        l.starts_with('>') || (l.starts_with("---") && l.contains(char::is_alphabetic)) || HEADERS.iter().any(|h| low.starts_with(h)) || low.contains("forwarded message")
            || (low.ends_with([':', '：']) && ["wrote", "schrieb", "a écrit", "escribió", "ha scritto", "escreveu"].iter().any(|w| has_word(&low, w)))
    })
}

/// Spaces run together, lines kept, and what only dresses the words taken off ("**482913**").
fn tidy(text: &str) -> String {
    let mut plain = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '*' | '`' => {
                let run = 1 + std::iter::from_fn(|| chars.next_if_eq(&c)).count();
                // More than two are a mask ("****4821").
                if run > 2 {
                    plain.extend(std::iter::repeat_n(c, run));
                }
            }
            '\u{200b}'..='\u{200d}' | '\u{2060}' | '\u{feff}' | '\u{ad}' => {}
            _ => plain.push(c),
        }
    }
    tidy_lines(&plain.replace("\r\n", "\n").replace('\r', "\n"))
}

// =============================================================================
// The closed list
// =============================================================================

/// The words of one language. `@` stands for the sender's name.
struct Lang {
    /// What a login code is called; and (`short`) once the subject has called it so, after "your" or "enter".
    phrases: &'static [&'static str],
    /// The same words other codes go by too: only in a mail or a sentence that speaks of signing in.
    shared: &'static [&'static str],
    short: &'static [&'static str],
    /// What may stand before those, as often as it likes: "one-time", "6-digit".
    kinds: &'static [&'static str],
    /// How a sentence that gives the code opens; and one that tells to type it.
    opens: &'static [&'static str],
    types: &'static [&'static str],
    /// What tells to type it, said of the code already given: what follows is a purpose or nothing.
    tells: &'static [&'static str],
    /// What a purpose begins with; and what an aim does, before its verb.
    to: &'static [&'static str],
    aims: &'static [&'static str],
    purposes: &'static [&'static str],
    is: &'static [&'static str],
    is_your: &'static [&'static str],
    /// What a subject about signing in says, besides the phrases.
    about: &'static [&'static str],
}

const LANGS: &[Lang] = &[
    Lang {
        phrases: &[
            "verification code", "login code", "log-in code", "log in code", "sign-in code", "sign in code", "signin code", "authentication code", "two-factor code",
            "two-factor authentication code", "two-step verification code", "2-step verification code", "2fa code", "mfa code", "multi-factor authentication code", "login verification code",
            "sign-in verification code", "login passcode", "sign-in passcode", "login pin", "sign-in pin", "two-step code", "multi-factor code", "verification passcode",
            "portal login code", "resident login code", "member login code", "workspace login code", "subscriber verification code", "portal verification code", "sign-in verification",
        ],
        shared: &["security code", "one-time code", "one time code", "one-time passcode", "one time passcode", "one-time password", "single-use code", "otp"],
        short: &["code", "passcode"],
        kinds: &["one-time", "one time", "single-use", "temporary", "quick", "following", "4-digit", "5-digit", "6-digit", "7-digit", "8-digit", "four-digit", "five-digit", "six-digit", "seven-digit", "eight-digit", "4-character", "5-character", "6-character", "7-character", "8-character"],
        opens: &["your", "here is your", "here's your", "here’s your", "this is your"],
        types: &[
            "enter", "use", "type", "put", "key in", "input", "please enter", "please use", "please type", "please put", "please key in", "just enter", "just use", "just type", "simply enter", "simply use", "simply type",
            "paste", "paste or type", "copy and paste", "or copy and paste", "please verify your email address by entering", "please confirm this email address by entering",
            "please confirm your email address by entering", "verify your email address by entering", "confirm your email address by entering",
        ],
        tells: &[
            "enter it", "use it", "type it", "enter this", "use this", "type this", "enter this code", "use this code", "type this code", "enter the code", "use the code", "type the code", "enter the code above", "use the code above", "please enter it", "please use it",
            "please enter this code", "please use this code", "please enter the code", "please use the code", "paste it", "paste this code", "copy it", "copy this code", "enter that code", "use that code",
        ],
        to: &["to", "for", "and"],
        aims: &["to"],
        purposes: &[
            "below", "above", "shown below", "from the subject line", "shown in the subject line", "in the subject line", "instead", "here", "now", "to sign in", "to log in", "to sign in to @", "to log in to @", "to log into @", "to sign in to your @ account", "to log in to your @ account", "to sign in to your account",
            "to log in to your account", "to log into your account", "to log into your @ account", "to sign in to your workspace", "to sign in to your @ workspace", "to sign in to your portal", "to sign in to your @ portal", "to sign in to the @ portal", "to sign in to the portal", "to sign in to your household account", "to sign in to the @ online services portal",
            "to log in to the @ portal", "to log in to the portal", "to log in to your workspace", "to log in to your @ workspace",
            "to continue", "to proceed", "to go on", "to continue signing in", "to continue signing in to @", "to continue logging in", "to continue logging in to @", "to finish signing in", "to finish signing in to @",
            "to finish signing in to your @ account", "to finish signing in to your account", "to finish signing in to your household account", "to finish signing in to the @ portal", "to finish logging in", "to finish logging in to @", "to finish logging into @", "to complete your sign-in", "to complete your sign-in to @",
            "to complete your login", "to complete your login to @", "to finish logging in at @", "to complete your @ sign-in", "to complete your @ login", "to complete the sign-in", "to complete sign-in", "to complete login", "to verify your sign-in", "to verify your sign-in to @",
            "to verify your login", "to verify your login to @", "to verify your @ login", "to verify your @ sign-in", "to confirm your sign-in", "to confirm your sign-in to @", "to confirm your login", "to confirm your login to @",
            "to verify it's you", "to verify it’s you", "to confirm it's you", "to confirm it’s you", "to confirm it is you", "to verify your email", "to verify your email address", "to verify your account", "to verify your identity",
            "to confirm your email", "to confirm your email address", "to confirm your identity", "to approve the sign-in",
            "to access @", "to access your @ account", "to access your account", "to access your accounts", "to access your workspace", "to access your @ workspace", "to access your portal", "to access your @ portal", "to access your dashboard", "to access your @ dashboard", "to access your course dashboard", "to access your campus account", "to access your online account", "to access the @ portal", "to access your documents",
            "to open your @ account", "to open your account", "to open your @ workspace", "to open your workspace", "to open your @ portal", "to open your portal",
            "and sign in", "and sign in to @", "for @", "in @", "in the @ app", "in the app", "in the @ client", "in the game client", "into the game client",
            "in your browser", "in your browser window", "in the login window", "into the login window", "in the sign-in window", "into the sign-in window", "into the @ login window", "in the @ login window", "in your open browser tab",
            "in the login form", "on the login form", "into the login form", "in the sign-in form", "on the sign-in form", "in the login box", "into the login box", "in the sign-in box", "into the sign-in box", "in the verification box", "into the verification box", "in the login prompt", "into the login prompt", "in the sign-in prompt", "into the sign-in prompt", "into the verification prompt",
            "where you requested it", "where you requested sign-in", "where you are signing in", "where prompted on the sign-in screen", "where prompted on the login screen", "where prompted",
            "to verify your account and sign in", "to finish signing in at @", "on the sign-in page", "on the login page", "on our sign-in page", "on our login page", "on the sign-in screen", "on the login screen", "on the patient sign-in screen", "on the patient portal login page", "on the @ sign-in page", "on the @ login page",
            "on the @ sign-in screen", "on the @ login screen", "in the @ login screen", "in the @ sign-in screen", "on the @ campus login screen", "on the verification screen", "into the login page", "in the sign-up window",
            "on the @ web portal", "on the @ portal", "on the student portal", "on the patient portal", "on the resident portal", "on the member portal", "on the portal",
            "to confirm this email address", "to confirm this email address on your @ account", "for the @ portal", "for the club portal", "for your @ workspace", "for your workspace", "for your @ account", "for your patient account",
        ],
        is: &["is"],
        is_your: &["is your"],
        about: &["sign in", "sign-in", "signing in", "log in", "login", "log-in", "logging in", "logging into", "verify", "verification", "confirm your"],
    },
    Lang {
        phrases: &["bestätigungscode", "anmeldecode", "anmelde-code", "login-code", "logincode", "verifizierungscode", "verifikationscode", "authentifizierungscode", "bestätigungs-code", "prüfcode", "zwei-faktor-code", "2fa-code"],
        shared: &["sicherheitscode", "einmalcode", "einmal-code", "einmalpasswort"],
        short: &["code"],
        kinds: &["einmaliger", "einmaligen", "temporärer", "temporären", "folgender", "folgenden", "4-stelliger", "4-stelligen", "5-stelliger", "5-stelligen", "6-stelliger", "6-stelligen", "7-stelliger", "7-stelligen", "8-stelliger", "8-stelligen"],
        opens: &["ihr", "dein", "hier ist ihr", "hier ist dein", "dies ist ihr", "dies ist dein"],
        types: &["geben sie", "bitte geben sie", "verwenden sie", "bitte verwenden sie", "verwenden sie bitte", "nutzen sie", "bitte nutzen sie", "nutzen sie bitte", "tippen sie", "bitte tippen sie", "gib", "bitte gib", "verwende", "bitte verwende", "nutze", "bitte nutze"],
        tells: &[
            "geben sie ihn", "verwenden sie ihn", "nutzen sie ihn", "geben sie diesen code", "verwenden sie diesen code", "nutzen sie diesen code", "geben sie den code", "verwenden sie den code", "bitte geben sie ihn",
            "bitte geben sie den code", "bitte geben sie diesen code", "gib ihn", "gib diesen code", "gib den code",
        ],
        to: &["um", "zum", "zur", "für"],
        aims: &["um"],
        purposes: &[
            "zum anmelden", "zum einloggen", "zum einloggen ein", "zum einloggen bei @", "zur anmeldung", "zur anmeldung ein", "zur anmeldung bei @", "zur anmeldung bei @ ein", "für die bestätigung in zwei schritten", "ein, um die anmeldung bei @ abzuschließen", "ein, um ihre anmeldung bei @ abzuschließen", "für @", "für das @", "für ihr konto", "für dein konto", "für die anmeldung", "für die anmeldung bei @", "für ihre anmeldung", "für ihre anmeldung im @", "für ihre anmeldung bei @", "für deine anmeldung", "für deine anmeldung bei @", "für den login bei @", "ein", ", um sich anzumelden", ", um sich bei @ anzumelden", "ein, um sich anzumelden",
            "ein, um sich bei @ anzumelden", "ein, um sich einzuloggen", "ein, um sich bei @ einzuloggen", "ein, um ihre anmeldung abzuschließen", ", um ihre anmeldung abzuschließen", "ein, um fortzufahren", ", um fortzufahren", "im browser ein", "im browser ein, um fortzufahren", "in der app ein", "auf der website ein", "im portal ein",
            "im anmeldefenster ein", "im @ anmeldefenster ein", "auf der anmeldeseite ein", "auf der @ anmeldeseite ein", "im anmeldeformular ein", "in das anmeldefeld ein", "im anmeldefeld ein", "im login-fenster ein", "auf der login-seite ein", "im spiel-client ein", "für ihr @ konto", "für dein @ konto", "im @ portal",
            "im anmeldefenster ein, um auf ihr konto zuzugreifen", "auf der anmeldeseite ein, um ihren arbeitsbereich zu öffnen", "im spiel-client ein, um dich anzumelden",
            ", um auf ihr konto zuzugreifen", "um auf ihr konto zuzugreifen", ", um dein konto zu öffnen", "um dein konto zu öffnen", ", um ihr konto zu öffnen", "um ihr konto zu öffnen", ", um ihren arbeitsbereich zu öffnen", "um ihren arbeitsbereich zu öffnen", ", um dich anzumelden", "um dich anzumelden", ", um dich bei @ anzumelden", "um dich bei @ anzumelden",
            "ein, um die anmeldung abzuschließen", "um sich anzumelden", "um sich bei @ anzumelden", "um sich einzuloggen", "um sich bei @ einzuloggen", "um fortzufahren",
        ],
        is: &["lautet", "ist"],
        is_your: &["ist ihr", "ist dein"],
        about: &["anmeldung", "anmelden", "anzumelden", "einloggen", "login", "verifizieren", "bestätigung in zwei schritten"],
    },
    Lang {
        phrases: &["code de vérification", "code de connexion", "code d'authentification", "code d’authentification", "code de validation", "code de connexion à usage unique", "code de vérification à usage unique", "code de sécurité à usage unique"],
        shared: &["code de sécurité", "code à usage unique", "code d'accès", "code d’accès", "code de confirmation", "code unique", "code temporaire"],
        short: &["code"],
        kinds: &["à usage unique", "temporaire", "unique", "suivant", "à 4 chiffres", "de 4 chiffres", "à 6 chiffres", "de 6 chiffres", "à 8 chiffres", "de 8 chiffres"],
        opens: &["votre", "voici votre", "voici le", "ceci est votre", "c'est votre", "c’est votre", "ton", "voici ton"],
        types: &["saisissez", "entrez", "utilisez", "tapez", "indiquez", "tapez simplement", "saisissez simplement", "entrez simplement", "veuillez saisir", "veuillez entrer", "veuillez utiliser", "veuillez taper", "veuillez indiquer", "merci de saisir", "merci d'entrer", "merci d’entrer", "merci d'utiliser", "merci d’utiliser", "copiez et collez"],
        tells: &["saisissez-le", "utilisez-le", "entrez-le", "saisissez ce code", "utilisez ce code", "entrez ce code", "saisissez le code", "utilisez le code", "entrez le code"],
        to: &["pour", "afin"],
        aims: &["pour"],
        purposes: &[
            "suivant", "ci-dessous", "ci-dessus", "pour vous connecter à votre compte", "pour vous connecter", "pour vous connecter à @", "pour vous connecter à votre compte @", "pour vous connecter à votre espace @", "pour vous connecter à votre espace client", "pour vous connecter à votre espace bancaire",
            "pour se connecter", "pour te connecter", "pour te connecter à @", "pour vous authentifier", "pour vous identifier", "pour confirmer votre identité", "pour valider votre identité", "pour ouvrir votre session",
            "pour @", "pour accéder à @", "pour accéder à votre compte", "pour accéder à votre compte @", "pour accéder à votre espace", "pour accéder à votre espace client", "pour accéder à votre espace @", "pour accéder à votre espace bancaire",
            "pour ouvrir votre compte", "pour ouvrir votre compte @", "pour ouvrir votre espace de travail", "pour ouvrir votre espace @", "pour ouvrir votre dossier patient en ligne",
            "pour continuer", "pour finaliser votre connexion", "pour finaliser la connexion", "pour terminer votre connexion", "pour terminer la connexion", "pour terminer votre connexion à @", "pour compléter votre connexion", "pour poursuivre votre connexion",
            "pour finaliser votre connexion à @", "pour confirmer votre connexion", "pour confirmer votre connexion à @", "pour valider votre connexion", "pour valider votre connexion à @", "pour vérifier votre identité", "pour valider votre authentification sur @",
            "sur la page de connexion", "sur la page de connexion du @", "sur la page de connexion de @", "sur la page d'authentification", "sur la page d’authentification", "sur l'écran de connexion", "sur l’écran de connexion", "dans l'écran de connexion", "dans l’écran de connexion",
            "dans l'application", "dans l’application", "dans l'application @", "dans l’application @", "sur le site @", "dans votre navigateur",
        ],
        is: &["est"],
        is_your: &["est votre", "est ton"],
        about: &["connexion", "connecter", "vérification", "vérifier", "authentification", "identification", "s'identifier", "s’identifier"],
    },
    Lang {
        phrases: &["código de verificación", "código de inicio de sesión", "código de autenticación", "código de seguridad de un solo uso"],
        shared: &["código de acceso", "código de seguridad", "código de un solo uso", "código temporal"],
        short: &["código"],
        kinds: &["de un solo uso", "temporal", "siguiente", "de 4 dígitos", "de 6 dígitos", "de 8 dígitos"],
        opens: &["tu", "su", "este es tu", "este es su", "aquí tienes tu", "aquí está tu", "aquí está su"],
        types: &["introduce", "introduzca", "ingresa", "ingrese", "usa", "escribe", "escriba", "utiliza", "utilice", "por favor introduce", "por favor ingresa", "por favor usa", "por favor escribe", "copia y pega"],
        tells: &["úsalo", "introdúcelo", "ingrésalo", "escríbelo", "usa este código", "introduce este código", "ingresa este código", "usa el código", "introduce el código", "ingresa el código"],
        to: &["para"],
        aims: &["para"],
        purposes: &[
            "de un solo uso", "a continuación", "para tu acceso", "para iniciar sesión", "para iniciar sesión en tu cuenta", "para iniciar sesión en tu banca en línea", "para iniciar sesión en tu banca digital", "para iniciar sesión en @", "para iniciar sesión en tu cuenta de @",
            "para entrar en tu cuenta", "para entrar a tu cuenta", "para entrar al @",
            "para ingresar a @", "para ingresar a tu cuenta", "para ingresar en tu cuenta",
            "para acceder a @", "para acceder a tu cuenta", "para acceder a tu cuenta de @", "para acceder al @", "para @", "de @", "para continuar",
            "para completar tu inicio de sesión", "para completar tu inicio de sesión en @", "para completar el inicio de sesión", "para completar el inicio de sesión en @", "para completar el inicio de sesión en tu cuenta", "para completar el inicio de sesión en tu banca digital",
            "para confirmar tu inicio de sesión", "para confirmar tu identidad", "para validar tu acceso", "para verificar tu identidad", "para verificar tu cuenta",
            "en la página de inicio de sesión", "en la página de login", "en la pantalla de inicio de sesión", "en la pantalla de inicio de sesión del @", "en la pantalla de acceso", "en la ventana de inicio de sesión", "en la ventana de acceso", "en la página de acceso", "en la app", "en la aplicación", "en tu navegador",
        ],
        is: &["es"],
        is_your: &["es tu", "es su"],
        about: &["iniciar sesión", "inicia sesión", "inicie sesión", "inicio de sesión", "autenticación", "verificación", "verificar"],
    },
    Lang {
        phrases: &["codice di verifica", "codice di autenticazione", "codice di login", "codice otp"],
        shared: &["codice di accesso", "codice d'accesso", "codice d’accesso", "codice di sicurezza", "codice monouso", "codice monouso di accesso", "codice di accesso monouso", "codice di conferma", "codice temporaneo"],
        short: &["codice"],
        kinds: &["monouso", "temporaneo", "seguente", "di 4 cifre", "a 4 cifre", "di 6 cifre", "a 6 cifre", "di 8 cifre", "a 8 cifre"],
        opens: &["il tuo", "ecco il tuo", "questo è il tuo", "il suo", "ecco il suo", "questo è il suo", "ecco il"],
        types: &["inserisci", "inserisca", "usa", "utilizza", "utilizzi", "digita", "immetti", "per favore inserisci", "per favore usa", "per favore digita", "copia e incolla"],
        tells: &["usalo", "inseriscilo", "digitalo", "usa questo codice", "inserisci questo codice", "digita questo codice", "usa il codice", "inserisci il codice", "digita il codice"],
        to: &["per"],
        aims: &["per"],
        purposes: &[
            "qui sotto", "monouso", "in due passaggi", "nella schermata di login", "nella schermata di accesso", "nella schermata di verifica", "nella finestra di accesso", "nella finestra di login",
            "per l'accesso", "per l’accesso", "per effettuare l'accesso", "per effettuare l’accesso", "per effettuare il login", "per completare il login", "per completare il login a @",
            "per accedere al tuo account", "per accedere al tuo profilo", "per accedere al @", "per accedere al tuo @", "per accedere", "per accedere a @", "per accedere al tuo account @", "per accedere ai servizi online del @", "per accedere ai servizi online di @",
            "per completare l'accesso all'area riservata", "per completare l'accesso all'area riservata di @", "per accedere all'area riservata", "per accedere all'area riservata di @",
            "per aprire il tuo spazio di lavoro @", "per aprire il tuo spazio di lavoro", "per aprire il tuo account @", "per aprire il tuo account", "per entrare nel tuo account",
            "per @", "per completare l'accesso", "per completare l’accesso", "per completare l'accesso a @", "per completare l'accesso al tuo account @", "per completare la verifica", "per verificare il tuo accesso", "per confermare l'accesso", "per confermare il tuo accesso", "per confermare la tua identità",
            "per continuare", "per proseguire", "per verificare la tua identità", "nella pagina di accesso", "nella pagina di login", "nell'app", "nell’app", "nell'app @", "nell’app @", "sul sito", "sul sito @", "sul portale", "sul portale @", "nel browser",
        ],
        is: &["è"],
        is_your: &["è il tuo", "è il suo"],
        about: &["accedere", "accedi", "verifica", "verificare", "autenticazione", "login", "l'accesso", "l’accesso"],
    },
    Lang {
        phrases: &["código de verificação", "código de login", "código de autenticação"],
        shared: &["código de acesso", "código de segurança", "código de uso único", "código único de acesso", "código temporário"],
        short: &["código"],
        kinds: &["de uso único", "único", "temporário", "seguinte", "de 4 dígitos", "de 6 dígitos", "de 8 dígitos"],
        opens: &["seu", "o seu", "este é o seu", "aqui está o seu", "aqui está seu"],
        types: &["use", "utilize", "digite", "insira", "informe", "é só digitar", "basta digitar", "basta inserir", "basta usar", "por favor digite", "por favor insira", "por favor use", "copie e cole"],
        tells: &["use-o", "digite-o", "insira-o", "use este código", "digite este código", "insira este código", "use o código", "digite o código", "insira o código"],
        to: &["para"],
        aims: &["para"],
        purposes: &[
            "abaixo", "de uso único", "para entrar na sua conta", "para entrar na conta", "para fazer login", "para fazer login em @", "para fazer login no @", "para fazer login na @",
            "para concluir seu login na @", "para concluir seu login no @", "para concluir o login na @", "para concluir o login no @",
            "para entrar", "para entrar em @", "para entrar no @", "para entrar na @", "para entrar na sua conta @", "para entrar na área de associados", "para entrar no seu painel", "para entrar no seu painel de projetos",
            "para acessar @", "para acessar sua conta", "para acessar a sua conta", "para acessar sua conta @", "para acessar os serviços municipais", "para acessar o portal", "para acessar o @",
            "ao @", "no @", "na @", "para @", "para continuar", "para concluir o login",
            "para concluir seu login", "para confirmar seu login", "para confirmar o login", "para confirmar sua identidade", "para verificar sua identidade", "para verificar sua conta",
            "na página de login", "na janela de login", "na tela de login", "na tela de acesso", "na tela de acesso do @", "na tela de entrada", "no aplicativo", "no app", "no navegador",
        ],
        is: &["é"],
        is_your: &["é o seu", "é seu"],
        about: &["entrar na sua conta", "entrar na conta", "fazer login", "autenticação", "verificação", "verificar", "login"],
    },
];

/// Between "enter" and the phrase.
const THIS: &[&str] = &[
    "your", "the", "this", "the following", "den", "diesen", "ihren", "deinen", "den folgenden", "folgenden", "le", "ce", "cet", "votre", "ton", "le suivant", "el", "este", "tu", "su", "el siguiente", "il", "questo", "il tuo", "il suo", "il seguente", "o", "este", "esse", "seu", "o seu", "o seguinte",
];

const GREETINGS: &[&str] = &["hi", "hello", "hey", "dear", "hallo", "bonjour", "hola", "olá", "oi", "ciao"];

/// Words of codes for something else, and of codes that are over: anywhere in the mail, whatever its
/// language. Up to five letters whole words, longer ones as a word's start.
const VETO: &[&str] = &[
    "tv", "tvs", "television", "console", "door", "doors", "doorbell", "gate", "locker", "lockbox", "keypad", "pickup", "parcel", "package", "driver", "courier", "gift", "voucher", "coupon", "discount", "promo", "referral", "reward", "rewards", "bonus", "gym", "backup",
    "recovery", "expired", "wifi", "webinar", "visitor", "printer", "scam", "scams", "scammer", "fraudster", "sample", "specimen",
    "fernseher", "konsole", "tür", "türcode", "türschloss", "schloss", "tor", "schließfach", "packstation", "abholung", "abholen", "abholcode", "paket", "paketbote", "fahrer", "bote", "lieferung", "gutschein", "geschenk", "rabatt",
    "wiederherstellung", "ersatzcode", "betrüger", "abgelaufen", "ungültig",
    "télé", "téléviseur", "télévision", "porte", "portail", "casier", "consigne", "retrait", "colis", "livreur", "livraison", "cadeau", "réduction", "secours", "récupération", "expiré", "périmé",
    "tele", "televisor", "televisión", "consola", "puerta", "edificio", "taquilla", "casillero", "recogida", "recoger", "retiro", "paquete", "repartidor", "envío", "entrega", "regalo", "cupón", "descuento", "respaldo",
    "recuperación", "caducado",
    "televisore", "porta", "portone", "cancello", "palestra", "armadietto", "ritiro", "ritirare", "pacco", "corriere", "consegna", "buono", "regalo", "sconto", "recupero", "scaduto",
    "televisão", "portão", "portaria", "edifício", "prédio", "armário", "cacifo", "retirada", "levantamento", "encomenda", "pacote", "entregador", "presente", "cupom", "desconto", "expirado", "expirou",
];
/// German joins its words: these end one too ("Wohnungstür").
const VETO_ENDS: &[&str] = &["tür", "schließfach", "paket", "gutschein", "fernseher", "konsole", "schloss", "abholung", "lieferung"];

/// The same of words that are in many a login code's mail as well ("in order to", "if this wasn't you,
/// your password can be changed"): in the subject or in the code's own line.
const VETO_NEAR: &[&str] = &[
    "device", "devices", "order", "orders", "delivery", "collect", "booking", "reservation", "ticket", "invoice", "receipt", "refund", "emergency", "used", "old", "cancelled", "canceled", "revoked", "invalid", "alert", "unusual",
    "suspicious", "changed", "example", "meeting", "guest", "room", "alarm", "parking",
    "gerät", "geräte", "bestellung", "buchung", "beispiel", "appareil", "commande", "réservation", "exemple", "billet", "dispositivo", "pedido", "reserva", "ejemplo", "ordine", "prenotazione", "esempio", "aparelho", "exemplo",
];

/// Anywhere in the mail, over a line's end too.
const ANYWHERE: &[&str] = &[
    "device code", "device authorization code", "device login code", "device sign-in code", "activation code", "/device", "/activate", "/tv", "/link", "/pair", "gerätecode", "code de l'appareil", "code de l’appareil",
    "código de dispositivo", "código del dispositivo", "código do dispositivo", "codice dispositivo", "codice del dispositivo",
    "pick-up", "back-up", "wi-fi", "bon d'achat", "bon d’achat", "delivery agent", "delivery person",
    // A number to compare, not to type: whoever says yes lets a device in.
    "same 6 digits", "same six digits", "same digits", "same number", "same code", "matches", "match the", "tap approve", "select approve", "choose approve", "tap yes", "tap 'yes", "tap “yes", "yes, approve", "press approve", "click approve",
    "not need to type", "n't need to type", "n't have to type", "need not type", "waiting to sign in", "waiting to log in", "wants to sign in", "wants to log in",
    "stimmt überein", "übereinstimm", "dieselbe zahl", "dieselben ziffern", "gleichen ziffern", "nicht eingeben", "correspond", "mêmes chiffres", "même numéro", "coincide", "mismos dígitos", "mismo número",
    "corrisponde", "stesse cifre", "stesso numero", "mesmos dígitos", "mesmo número",
    "was entered", "phone ending", "number ending", "phone number ending",
    // A house's door in Spanish; in English a customer's pages.
    "el portal", "del portal", "al portal",
    "no longer work", "no longer valid", "no longer be used", "cannot be used", "can't be used", "can’t be used", "has expired", "already been used", "already used", "was used", "gilt nicht mehr", "nicht mehr gültig", "n'est plus valable", "n’est plus valable", "ya no es válido", "ya no funciona",
    "non è più valido", "não é mais válido", "já não é válido",
    "% off", "off your", "at checkout", "free shipping", "promo code", "discount code", "coupon code",
];

/// Words that tell to type, in all six languages, each as it stands; and the starts of those with many
/// endings ("introdúcelo", "utilizzalo").
const TYPES: &[&str] = &[
    "enter", "entering", "type", "typing", "use", "using", "input", "put", "punch", "key", "submit",
    "gib", "geben", "gebe", "eingeben", "einzugeben", "tippen", "tippe", "eintippen", "verwenden", "verwende", "nutzen", "nutze", "benutzen",
    "entrez", "entrer", "tapez", "taper", "rentrez", "composez", "indiquez", "usa", "úsalo", "usar", "teclea", "marca", "digita", "digitalo", "digitare", "digite", "digitar", "usalo", "usare", "scrivi", "escreva", "coloque",
];
const TYPE_STARTS: &[&str] =
    &["saisi", "utilis", "utiliz", "utilíz", "introduc", "introdúc", "introduz", "introdúz", "introduis", "ingres", "ingrés", "escrib", "escríb", "inseri", "insir", "insér", "immett"];
/// What a stranger's sign-in waits on. (A TV and a console are in `VETO` too.) German ones end a word:
/// "Streaminggerät".
const DEVICES: &[&str] = &[
    "device", "devices", "tv", "tvs", "television", "console", "screen", "screens", "display", "displays", "hub", "hubs", "monitor", "projector", "kiosk", "terminal", "speaker", "speakers", "headset", "headphones", "earbuds",
    "handset", "tablet", "tablets", "watch", "smartwatch", "car", "vehicle", "camera", "lock", "thermostat", "router", "stick", "dongle", "box", "player", "frame", "panel", "appliance", "plugin", "cli",
    "beamer", "auto", "fahrzeug", "brille", "armbanduhr",
    "appareil", "appareils", "écran", "écrans", "ecran", "enceinte", "casque", "imprimante", "projecteur", "montre", "voiture", "véhicule", "caméra", "serrure", "routeur", "tablette", "boîtier", "lecteur", "parleur", "combiné",
    "dispositivo", "dispositivos", "pantalla", "aparato", "altavoz", "auriculares", "impresora", "proyector", "reloj", "coche", "carro", "vehículo", "cámara", "cerradura", "termostato", "tableta", "reproductor", "gafas",
    "dispositivi", "schermo", "apparecchio", "altoparlante", "cuffie", "stampante", "proiettore", "orologio", "macchina", "telecamera", "fotocamera", "serratura", "lettore", "veicolo", "visore",
    "aparelho", "aparelhos", "tela", "ecrã", "falante", "auscultadores", "impressora", "projetor", "relógio", "câmera", "câmara", "fechadura", "roteador", "veículo", "leitor", "óculos",
];
const DEVICE_ENDS: &[&str] = &["gerät", "geräte", "geräten", "geräts", "bildschirm", "anzeige", "display", "fernseher", "konsole", "lautsprecher", "kopfhörer", "drucker", "printer", "kamera"];
/// A phone is one where it's another than the one in the hand.
const PHONES: &[&str] = &["phone", "phones", "smartphone", "cellphone", "handy", "telefon", "téléphone", "teléfono", "móvil", "telefono", "cellulare", "telefone", "celular", "telemóvel"];
const OTHER: &[&str] = &[
    "other", "second", "another", "new", "different", "zweites", "zweiten", "zweite", "anderes", "anderen", "neues", "neuen", "autre", "deuxième", "nouveau", "otro", "segundo", "nuevo", "altro", "secondo", "nuovo", "outro",
    "novo",
];
/// Beside a device: the one the mail's reader is signing in on ("on a new device", "this device").
const THIS_ONE: &[&str] = &[
    "new", "this", "unrecognized", "unrecognised", "unfamiliar", "unknown", "neues", "neuen", "neue", "dieses", "diesem", "diese", "unbekanntes", "unbekannten", "nouvel", "nouveau", "nouveaux", "cet", "ce", "nuevo", "este",
    "desconocido", "nuovo", "questo", "sconosciuto", "novo", "desconhecido",
];
/// What a code does that lets a device in: these say so alone,
const PAIRS: &[&str] = &[
    "pair", "pairs", "paired", "pairing", "koppeln", "koppelt", "koppelst", "gekoppelt", "kopplung", "verknüpfen", "verknüpft", "verknüpfung", "verbindet", "verbinden", "autorisieren", "aktivieren", "aktiviert", "relier", "relie",
    "associer", "associe", "jumeler", "jumelle", "jumelage", "appairer", "appairage", "vincular", "vincula", "vinculación", "vinculação", "emparejar", "empareja", "enlazar", "enlaza", "abbinare", "abbina", "abbinamento",
    "associare", "associa", "associar", "parear", "pareamento", "emparelhar",
];
/// and these before "your", "a", "this": "If the link doesn't work" isn't one.
const LINKS: &[&str] = &[
    "link", "links", "linking", "connect", "connects", "connecting", "authorize", "authorizes", "authorise", "authorises", "authorizing", "authorising", "activate", "activates", "activating", "connecter", "connecte", "autoriser",
    "autorise", "activer", "active", "conectar", "conecta", "autorizar", "autoriza", "activar", "activa", "collegare", "collega", "connettere", "connette", "autorizzare", "autorizza", "attivare", "attiva", "ativar", "ativa",
];
const ONES: &[&str] = &[
    "your", "a", "an", "the", "this", "that", "another", "votre", "un", "une", "le", "la", "l", "ce", "cet", "cette", "tu", "su", "una", "el", "este", "esta", "il", "lo", "questo", "questa", "seu", "sua", "um", "uma", "o",
    "outro", "otro",
];
/// "Sharing this code gives another handset access."
const GIVES: &[&str] = &["give", "gives", "giving", "grant", "grants", "gibt", "gewährt", "erhält", "donne", "donnent", "dà", "dá", "concede", "consente"];
const ACCESS: &[&str] = &["access", "zugriff", "zugang", "accès", "acceso", "accesso", "acesso"];
/// Speaking of the code, or of "this".
const THE_CODE: &[&str] = &["code", "codes", "passcode", "pin", "number", "código", "codice", "this", "it", "dies", "dieser", "ce", "cela", "ceci", "este", "esto", "questo", "isto"];
/// The last part of an address where a device's code is typed in: "streambox.example/tv8", "shopbox.example/code".
const ADDRESSES: &[&str] = &["link", "activation", "begin", "code", "connect"];

/// What a sentence speaks of.
#[derive(Clone, Copy, Default)]
struct Speaks {
    types: bool,
    device: bool,
    /// A device other than "this" or "a new" one.
    another: bool,
    lets_in: bool,
    code: bool,
}

/// Whether the code signs in, pairs or links a device: a sentence tells to type something in and names
/// one, whatever stands between, or the sentence before names it; or a sentence says that the code does.
/// "We saw a new device" is in many a login code's mail, before "Enter this code" too.
fn for_a_device(bodies: &[&String]) -> bool {
    bodies.iter().any(|body| {
        let said: Vec<Speaks> = sentences(body).iter().map(|s| speaks_of(s)).collect();
        said.iter().enumerate().any(|(n, s)| {
            let (before, after) = (n.checked_sub(1).map(|n| said[n]).unwrap_or_default(), said.get(n + 1).copied().unwrap_or_default());
            (s.types && (s.device || before.another)) || (s.lets_in && (s.code || before.code || after.code))
        })
    })
}

/// A body's sentences, each as its words. One goes on over a line's end, over a paragraph's too where the
/// next begins in small letters or the last one announced it ("On your screen:").
fn sentences(body: &str) -> Vec<Vec<String>> {
    let mut out = vec![vec![]];
    let (mut blank, mut announced) = (false, false);
    for line in body.lines() {
        if line.is_empty() {
            blank = true;
            continue;
        }
        if blank && !announced && line.chars().find(|c| c.is_alphabetic()).is_some_and(|c| !c.is_lowercase()) {
            out.push(vec![]);
        }
        (blank, announced) = (false, line.ends_with([':', '：']));
        for piece in line.split(' ') {
            // "Boston, USA" isn't the Italian "usa".
            let words = piece.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty() && *w != "USA");
            out.last_mut().expect("one at least").extend(words.map(str::to_lowercase));
            // "(Boston, USA)." too.
            if ends_a_sentence(&piece.replace([')', '"', '”'], "")) {
                out.push(vec![]);
            }
        }
    }
    out.retain(|s| !s.is_empty());
    out
}

fn speaks_of(words: &[String]) -> Speaks {
    let mut said = Speaks::default();
    let (mut gives, mut access) = (false, false);
    for (n, word) in words.iter().enumerate() {
        let word = word.as_str();
        let near = |back: usize, on: usize, of: &[&str]| words[n.saturating_sub(back)..words.len().min(n + on + 1)].iter().any(|w| of.contains(&w.as_str()));
        said.types |= TYPES.contains(&word) || TYPE_STARTS.iter().any(|w| word.starts_with(w));
        if DEVICES.contains(&word) || DEVICE_ENDS.iter().any(|w| word.ends_with(w)) || (PHONES.contains(&word) && near(2, 1, OTHER)) {
            // "On the sign-in screen", "into the sign-in box", "sur l'écran de connexion",
            // "en la pantalla de inicio de sesión", "na tela de login" are UI controls, not devices.
            let prev = |k: usize| n.checked_sub(k).map(|i| words[i].as_str()).unwrap_or_default();
            let next = |k: usize| words.get(n + k).map(String::as_str).unwrap_or_default();
            let login_before = matches!(prev(1), "login" | "verification") || (prev(1) == "in" && matches!(prev(2), "sign" | "log"));
            let login_after = (matches!(next(1), "de" | "di" | "d") && matches!(next(2), "connexion" | "login" | "acceso" | "accesso" | "acesso" | "entrada" | "vérification" | "verificación" | "verifica" | "verificação"))
                || (next(1) == "de" && next(2) == "inicio" && next(3) == "de" && matches!(next(4), "sesión" | "sesion"));
            if (matches!(word, "screen" | "écran" | "ecran" | "pantalla" | "schermo" | "schermata" | "tela" | "ecrã") && (login_before || login_after))
                || (word == "box" && login_before)
            {
                continue;
            }
            said.device = true;
            said.another |= !near(1, 1, THIS_ONE);
        }
        said.lets_in |= PAIRS.contains(&word) || (LINKS.contains(&word) && words.get(n + 1).is_some_and(|w| ONES.contains(&w.as_str())));
        said.code |= THE_CODE.contains(&word) || word.ends_with("code");
        gives |= GIVES.contains(&word) || (word == "da" && near(0, 1, ACCESS));
        access |= ACCESS.contains(&word);
    }
    said.lets_in |= gives && access;
    said
}

/// Whether an address in the text, or behind any of the HTML's links, is one for a device's code:
/// "streambox.example/tv8", "activate.harbor.example", "harbor.example/device-login".
fn addresses_a_device(whole: &str, html: Option<&str>) -> bool {
    let for_one = |part: &str| {
        ["device", "activate", "pair"].iter().any(|w| part.starts_with(w))
            || matches!(part, "mytv" | "smarttv")
            || part.strip_prefix("tv").is_some_and(|rest| rest.bytes().all(|b| b.is_ascii_digit()) || ["sign", "log", "code", "auth", "link", "activ", "connect", "pair", "start"].iter().any(|w| rest.starts_with(w)))
    };
    // Whole names of two parts at least, or it's a piece of a style or a sentence.
    let is_host = |s: &str| {
        let s = s.split(':').next().unwrap_or_default();
        s.contains('.') && s.split('.').all(|l| !l.is_empty() && l.chars().all(|c| c.is_alphanumeric() || c == '-' || c == '_')) && s.rsplit('.').next().is_some_and(|l| l.len() >= 2 && l.chars().all(char::is_alphabetic))
    };
    let is_one = |word: &str| {
        let mut word = word.trim_end_matches(['.', '!', ':', ';']).to_owned();
        // Written so inside another address, or in the HTML; twice, where one forwards to one that does.
        for _ in 0..2 {
            for (code, sign) in [("%25", "%"), ("%2f", "/"), ("%3a", ":"), ("%3f", "?"), ("%23", "#"), ("%26", "&"), ("%3d", "="), ("&#47;", "/"), ("&#x2f;", "/"), ("&amp;", "&")] {
                word = word.replace(code, sign);
            }
        }
        let address = word.split_once("//").map_or(word.as_str(), |(_, rest)| rest);
        let mut parts = address.split('/').map(|p| p.split(['?', '#', '&']).next().unwrap_or_default());
        parts.next().is_some_and(|host| is_host(host) && host.split(['.', '-', '_']).any(for_one))
            || (is_host(address.split(['/', '?', '#']).next().unwrap_or_default())
                && parts.any(|part| ADDRESSES.contains(&part.split('.').next().unwrap_or_default()) || part.split(['.', '-', '_', ':']).any(for_one)))
    };
    let html = html.unwrap_or_default().to_lowercase();
    [whole, &html].iter().any(|t| t.split(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '<' | '>' | '(' | ')' | ',')).any(|word| word.contains('.') && is_one(word)))
}

/// Whether a text has a number of four characters or more: "918274", "918 274", "K7Q2MX", "2026".
fn has_a_number(text: &str) -> bool {
    let run = |s: &str| s.bytes().filter(u8::is_ascii_digit).count() >= 4;
    text.split(|c: char| !c.is_ascii_alphanumeric()).any(|w| w.len() >= 4 && w.bytes().filter(u8::is_ascii_digit).count() >= 2) || text.split(|c: char| !c.is_ascii_digit() && !matches!(c, ' ' | '-' | '.')).any(run)
}

/// What a code can be for besides signing in, and what it's told to whom: words as they stand, and the
/// starts of those with many endings.
const OTHERS: &[&str] = &[
    "pay", "bill", "money", "disable", "close", "closing", "agent", "agents", "representative", "read", "tell", "give", "ship", "book", "booking", "bookings", "flight", "vote", "voting", "cash", "remove", "bet", "bets", "loan", "sign the",
    "rechnung", "geld", "pin", "schließen", "löschen", "nennen", "versenden", "buchen", "flug", "bargeld", "kauf", "empfänger", "wette", "vorlesen", "vorzulesen", "abheben", "abzuheben", "abmelden", "abzumelden", "hinzufügen", "hinzuzufügen",
    "payer", "argent", "passe", "couper", "fermer", "conseiller", "lire", "donner", "vol", "voter", "signer", "espèces", "retirer", "changer", "modifier", "prêt", "pari",
    "pagar", "dinero", "apagar", "cerrar", "agente", "leer", "leerlo", "enviar", "vuelo", "votar", "firmar", "retirar", "efectivo", "canjear", "quitar", "baja", "dárselo",
    "pagare", "bolletta", "denaro", "password", "spegnere", "chiudere", "leggere", "leggerlo", "spedire", "volo", "votare", "firmare", "contanti", "iscrizione", "darlo",
    "dinheiro", "senha", "desligar", "encerrar", "excluir", "ler", "voo", "assinar", "sacar", "resgatar", "abrir",
];
const OTHER_STARTS: &[&str] = &[
    "payment", "transfer", "deactivat", "delet", "cancel", "reservation", "election", "contract", "withdraw", "purchas", "redeem", "chang", "recover", "unsubscrib", "payee", "export", "passwor", "reset",
    "bezahl", "zahlung", "überweis", "kennwort", "zurücksetz", "zurückzusetz", "ausschalt", "auszuschalt", "abschalt", "deaktivier", "kündig", "mitarbeiter", "buchung", "abstimm", "abzustimm", "vertrag", "unterschreib", "entfern", "änder",
    "wiederherst", "wiederherzust", "kredit", "bestellung", "exportier",
    "paiement", "facture", "virement", "réinitialis", "désactiv", "supprim", "résili", "expédi", "réserv", "contrat", "achat", "récupér", "désabonn", "bénéficiaire", "commande", "annul",
    "pago", "factura", "contraseñ", "restablec", "desactiv", "elimin", "reserv", "compra", "cambi", "recuper", "beneficiari", "préstamo", "pedido", "apuesta",
    "pagament", "bonific", "reimpost", "disattiv", "prenot", "preleva", "acquist", "rimuov", "prestito", "ordine", "esport", "scommess", "operator",
    "redefin", "desativ", "atendent", "assinatur", "remov", "alter", "beneficiári", "empréstimo", "aposta",
];
/// "If this wasn't you, change your password", "No password needed": after one of these they say nothing.
/// ("t" is what's left of "didn't".)
const NOTS: &[&str] = &["never", "not", "no", "without", "t", "nicht", "kein", "keine", "keinen", "nie", "niemals", "ohne", "pas", "jamais", "sans", "n", "nunca", "sin", "non", "mai", "senza", "não", "sem"];

/// A sentence without the sender's name, where that has two words or more: "Your Kestrel Pay login code" is
/// about no payment.
fn without_names(words: &[String], names: &[String]) -> Vec<String> {
    let mut words = words.to_vec();
    for name in names {
        let name: Vec<&str> = name.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
        while name.len() > 1 && let Some(at) = words.windows(name.len()).position(|w| w == name) {
            words.drain(at..at + name.len());
        }
    }
    words
}

/// Whether a sentence says that the code, or anything else, is for something other than signing in.
fn for_another_thing(words: &[String]) -> bool {
    const STAFF: &[&str] = &["representative", "representatives", "agent", "agents", "mitarbeiter", "conseiller", "agente", "operatore", "atendente"];
    const ASKS: &[&str] = &[
        "ask", "request",
        "fragen", "verlangen", "anfordern", "bitten",
        "demander", "demandera", "demanderont", "réclamer",
        "pedir", "pedirá", "pedirán", "pedirão", "solicitar", "solicitará",
        "chiedere", "chiederà", "chiederanno", "richiedere",
    ];
    let at = |n: usize| words.get(n).map(String::as_str).unwrap_or_default();
    words.iter().enumerate().take_while(|(_, w)| !NOTS.contains(&w.as_str())).any(|(n, word)| {
        let word = word.as_str();
        let before = n.checked_sub(1).map(at).unwrap_or_default();
        let code = match word {
            // "One-time password", "your login PIN".
            "password" => before == "time",
            "pin" => ["login", "in"].contains(&before),
            // Security disclaimer: "Harbor representatives will never ask for this code."
            w if STAFF.contains(&w) => {
                let tail = &words[n + 1..words.len().min(n + 10)];
                tail.iter()
                    .take(4)
                    .position(|w| NOTS.contains(&w.as_str()))
                    .is_some_and(|p| tail[p + 1..].iter().any(|w| ASKS.contains(&w.as_str())))
            }
            _ => false,
        };
        !code && (OTHERS.contains(&word) || OTHER_STARTS.iter().any(|w| word.starts_with(w)) || (word == "turn" || word == "turning") && words[n..].iter().take(6).any(|w| w == "off") || word == "order" && before != "in")
    })
}

/// Whether one of these words stands in a text in lower case.
fn vetoed(low: &str, words: &[&str]) -> bool {
    low.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).any(|word| {
        words.iter().any(|v| if v.chars().count() <= 5 { word == *v } else { word.starts_with(v) }) || VETO_ENDS.iter().any(|v| word.ends_with(v))
    })
}

// =============================================================================
// Reading a sentence against it
// =============================================================================

/// A line of the subject or a body.
struct Line<'a> {
    text: &'a str,
    /// In lower case, byte for byte in the same places.
    low: String,
    /// Whether a sentence may start with it: it opens a paragraph, or the line before ended its own. Not
    /// under a line that announces it ("Our emails look like this:"), and not in the middle of one.
    opens: bool,
    /// It stands under such a line: whatever it says, somebody else said it ("You wrote:").
    announced: bool,
    speaks: bool,
}

impl<'a> Line<'a> {
    fn all(body: &'a str) -> Vec<Line<'a>> {
        let mut lines: Vec<Line<'a>> = Vec::new();
        let mut blank = true;
        for text in body.lines() {
            if text.is_empty() {
                blank = true;
                continue;
            }
            let opens = lines.last().is_none_or(|l| if blank { !l.text.ends_with([':', '：']) } else { ends_a_sentence(l.text) });
            let low = lowercase_same_offsets(text);
            let announced = blank && lines.last().is_some_and(|l| l.text.ends_with([':', '：']));
            lines.push(Line { text, opens, announced, speaks: speaks_of_signing_in(&low), low });
            blank = false;
        }
        lines
    }

    /// Whether another number than the code stands alone here, or after a word for a code, or in an
    /// entry/alternative slot ("Code 2: 918274", "or enter 918274", "482913 / 918274").
    fn has_another(&self, code: &str) -> bool {
        let other = |at: usize, alone: bool, strict_code: bool| {
            code_at(self.text, at).is_some_and(|(end, read)| {
                if strict_code && read.is_none() {
                    return false;
                }
                // "This code is valid for 10 minutes": a login code has four at least.
                let number = self.text[at..end].bytes().filter(u8::is_ascii_digit).count() >= 2 && self.text[at..end].bytes().filter(u8::is_ascii_alphanumeric).count() >= 4;
                // The same one again, in an address, is no other.
                let same = self.text[at..end].chars().filter(char::is_ascii_alphanumeric).eq(code.chars());
                number && !same && (!alone || !self.text[end..].contains(char::is_alphanumeric)) && read.as_deref() != Some(code)
            })
        };
        let past = |at: usize, skip: fn(char) -> bool| at + self.low[at..].find(|c| !skip(c)).unwrap_or(self.low.len() - at);
        if other(past(0, |c| !c.is_alphanumeric()), true, false) {
            return true;
        }
        let code_words = ["code", "codes", "passcode", "passcodes", "password", "pin", "otp", "passwort", "código", "codice"].iter().any(|word| {
            self.low.match_indices(word).any(|(at, _)| {
                let mut at = past(at + word.len(), |c| !c.is_alphanumeric());
                if at == self.low.len() {
                    return false;
                }
                // "Code 1: 482913", "Code #2: 918274", "Code B: 918274".
                let tok_end = at + self.low[at..].find(|c: char| !c.is_alphanumeric()).unwrap_or(self.low.len() - at);
                if tok_end - at == 1 && self.low[tok_end..].trim_start().starts_with([':', '：', '=', '-', '–', '—']) {
                    at = past(tok_end, |c| !c.is_alphanumeric());
                }
                if let Some(is) = LANGS.iter().flat_map(|l| l.is).find(|is| self.low[at..].strip_prefix(**is).is_some_and(|r| r.starts_with([' ', ':']))) {
                    at = past(at + is.len(), |c| !c.is_alphanumeric());
                }
                other(at, false, false)
            })
        });
        if code_words {
            return true;
        }
        // A second code-shaped token after an entry verb or explicit alternative cue ("try 918274", "previous: 918274",
        // "enter 918274", "Ou utilisez 918274", "Oder nutzen Sie 918274", or "482-913 or 918-274" right beside the code).
        const ENTRY_VERBS: &[&str] = &[
            "enter", "use", "type", "try", "input", "put", "previous", "earlier", "fallback", "alternative", "secondary", "sent",
            "geben", "gib", "verwenden", "verwende", "nutzen", "nutze", "tippen", "tippe", "probieren",
            "saisissez", "entrez", "utilisez", "tapez", "essayez", "indiquez",
            "introduce", "introduzca", "ingresa", "ingrese", "usa", "escribe", "escriba", "utiliza", "utilice", "prueba",
            "inserisci", "inserisca", "utilizza", "utilizzi", "digita", "immetti", "prova",
            "utilize", "digite", "insira", "informe", "tente",
        ];
        let after_verb = ENTRY_VERBS.iter().any(|word| {
            self.low.match_indices(word).filter(|&(at, _)| word_boundary(&self.low, at, at + word.len())).any(|(at, _)| {
                let mut at = past(at + word.len(), |c| !c.is_alphanumeric());
                if at == self.low.len() {
                    return false;
                }
                for skip in ["sie", "bitte"] {
                    if self.low[at..].strip_prefix(skip).is_some_and(|r| r.starts_with([' ', ':'])) {
                        at = past(at + skip.len(), |c| !c.is_alphanumeric());
                    }
                }
                if let Some(is) = LANGS.iter().flat_map(|l| l.is).find(|is| self.low[at..].strip_prefix(**is).is_some_and(|r| r.starts_with([' ', ':']))) {
                    at = past(at + is.len(), |c| !c.is_alphanumeric());
                }
                other(at, false, true)
            })
        });
        if after_verb {
            return true;
        }
        // "482-913 or 918-274", "482913 / 918274", "482913 ou 918274" directly after the code itself on the same line.
        const CONJ: &[&str] = &["/", "or ", "and ", "oder ", "und ", "ou ", "et ", "o ", "y ", "e "];
        let mut i = 0;
        while i < self.text.len() {
            let ch = self.text[i..].chars().next().unwrap();
            if ch.is_ascii_alphanumeric()
                && (i == 0 || !self.text[..i].chars().next_back().is_some_and(char::is_alphanumeric))
                && let Some((end, Some(read))) = code_at(self.text, i)
                && read == code
            {
                let rest = self.low[end..].trim_start();
                if let Some(after) = CONJ.iter().find_map(|c| rest.strip_prefix(c)) {
                    let target = self.low.len() - after.trim_start().len();
                    if other(target, false, true) {
                        return true;
                    }
                }
                i = end;
                continue;
            }
            i += ch.len_utf8();
        }
        false
    }
}

/// Whether a line ends its sentence: with a full stop after a whole word, not after "e.g." or "z. B.".
fn ends_a_sentence(line: &str) -> bool {
    let trimmed = line.trim_end();
    let Some(said) = trimmed.strip_suffix(['.', '!', '?', ';']) else { return false };
    let word = said.rsplit(|c: char| !c.is_alphanumeric()).next().unwrap_or_default();
    if !word.is_empty() && word.bytes().all(|b| b.is_ascii_digit()) && said.rsplit(' ').next().is_some_and(|piece| piece.len() >= 7) {
        return true;
    }
    if trimmed.ends_with(['!', ';']) && !word.is_empty() {
        return true;
    }
    word.chars().count() >= 3 && !word.eq_ignore_ascii_case("etc")
}

impl Lang {
    /// Whether a subject in lower case calls the code what it is.
    fn calls_it(&self, subject: &str) -> bool {
        self.phrases.iter().chain(self.shared).any(|p| has_word(subject, p))
    }
}

/// One line, read in one language.
#[derive(Clone, Copy)]
struct Reader<'a> {
    line: &'a Line<'a>,
    /// The next line with anything on it.
    next: Option<&'a Line<'a>>,
    lang: &'a Lang,
    names: &'a [String],
    /// The subject or this line (or a following `told` line) speaks of signing in.
    speaks: bool,
    /// The next line explicitly tells the reader to enter this code to sign in.
    told: bool,
    /// The subject alone does.
    about: bool,
    /// The subject strictly speaks of signing/logging in (not generic "confirm your email").
    strict_login_subject: bool,
    /// This line is the subject.
    is_subject: bool,
    /// The subject names the code, so "your code" can only be that one.
    calls_it: bool,
    /// The email mentions a permanent identifier ("customer number", "member ID").
    has_perm_id: bool,
}

impl Reader<'_> {
    fn read(&self, found: &mut BTreeSet<Option<String>>, used_bare: &mut bool) {
        let mut near = None;
        let mut take = |code: Option<Option<String>>| {
            if let Some(code) = code {
                // Asked once a line, and only of the few that get here.
                let near = *near.get_or_insert_with(|| {
                    // "You're signing in on a new device. Enter ..." is about this one (`for_a_device`).
                    // "can only be used once" is passive infinitive ("be used"), not past-tense "was used".
                    let said = sentences(self.line.text);
                    let mut filtered = Vec::new();
                    for s in &said {
                        if speaks_of(s).another {
                            return true;
                        }
                        for (i, w) in s.iter().enumerate() {
                            if DEVICES.contains(&w.as_str()) || DEVICE_ENDS.iter().any(|e| w.ends_with(e)) {
                                continue;
                            }
                            if w == "used"
                                && i >= 1
                                && s[i - 1] == "be"
                                && s.get(i + 1).map(String::as_str) == Some("once")
                                && !s[i.saturating_sub(5)..i - 1].iter().any(|p| NOTS.contains(&p.as_str()) || matches!(p.as_str(), "cannot" | "longer"))
                            {
                                continue;
                            }
                            filtered.push(w.as_str());
                        }
                    }
                    vetoed(&filtered.join(" "), VETO_NEAR)
                });
                found.insert(code.filter(|_| !near));
            }
        };
        if self.line.opens {
            if let Some((code, bare)) = self.code_first() {
                if bare && code.is_some() {
                    *used_bare = true;
                }
                take(Some(code));
            }
        }
        for at in self.starts() {
            if let Some((code, bare)) = self.code_last(at) {
                if bare && code.is_some() {
                    *used_bare = true;
                }
                take(Some(code));
            }
            // "Use it to reset your password": a number to offer nowhere.
            if self.is_for_another(at) {
                take(Some(None));
            }
        }
    }

    /// Whether a sentence tells to type the code already given for anything but signing in; or the subject
    /// says what the code is for, and it's another thing.
    fn is_for_another(&self, at: usize) -> bool {
        let low = &self.line.low;
        // "Use it", or by its name: "Use this login code".
        let by_name = self.any(at, self.lang.types).and_then(|on| self.phrase(self.any(on, THIS).unwrap_or(on), true, false)).map(|(end, _)| end);
        if let Some(on) = by_name.max(self.any(at, self.lang.tells)) {
            let number = low[on..].starts_with('(') || code_at(self.line.text, on).is_some();
            // "Geben Sie diesen Code niemals weiter."
            if low[on..].split(|c: char| !c.is_alphanumeric()).next().is_some_and(|w| NOTS.contains(&w)) {
                return false;
            }
            let on = self.closed(self.name(on).unwrap_or(on));
            return !number && !self.ends(on) && !low[on..].starts_with([':', '：']);
        }
        self.is_subject
            && self.lang.phrases.iter().chain(self.lang.shared).flat_map(|p| low.match_indices(p).map(|(at, p)| at + p.len())).any(|on| {
                let on = self.blank(on);
                let on = self.name(on).unwrap_or(on);
                let ends = self.closed(on);
                (self.any(on, self.lang.to).is_some() || self.any(ends, self.lang.to).is_some()) && ends < low.len() && !low[ends..].starts_with(|c: char| !c.is_alphanumeric())
            })
    }

    /// Whether a sentence here has an aim that isn't signing in: "to", "um", "pour", "para", "per" and a verb.
    /// Not after a "not", and not one that says nothing ("to protect your account").
    fn aims_elsewhere(&self) -> bool {
        let low = &self.line.low;
        let word_at = |at: usize| &low[at..at + low[at..].find(|c: char| !c.is_alphanumeric()).unwrap_or(low.len() - at)];
        self.lang.aims.iter().any(|aim| {
            low.match_indices(aim).filter(|&(at, _)| word_boundary(low, at, at + aim.len())).any(|(at, _)| {
                let start = low[..at].match_indices(' ').rfind(|&(end, _)| ends_a_sentence(&low[bound(low, end.saturating_sub(24))..end])).map_or(0, |(end, _)| end + 1);
                let said_not = low[start..at].split(|c: char| !c.is_alphanumeric()).any(|w| NOTS.contains(&w));
                let on = self.blank(at + aim.len());
                let verb = word_at(on);
                let is_verb = match *aim {
                    "to" => !verb.is_empty() && !TO_WHOM.contains(&verb) && !self.line.text[on..].starts_with(|c: char| c.is_uppercase() || c.is_ascii_digit()),
                    "um" => low[on..].split(['.', '!', '?']).next().is_some_and(|rest| rest.split(|c: char| !c.is_alphanumeric()).any(|w| w == "zu" || (w.ends_with("en") && w.rfind("zu").is_some_and(|at| at > 0)))),
                    _ => ["ar", "er", "ir", "or", "re", "arlo", "erlo", "irlo", "arte", "arse", "erse", "irse"].iter().any(|e| verb.ends_with(e)) || matches!(verb, "vous" | "le" | "la" | "les" | "l" | "te"),
                };
                // Signing in, in whichever language has the word too ("para"), and nothing besides.
                let ends = LANGS.iter().map(|lang| Reader { lang, ..*self }.closed(at)).chain((low[..at].ends_with(", ")).then(|| self.closed(at - 2)).filter(|&ends| ends > at)).max().unwrap_or(at);
                let matched = low[at..ends].trim_end();
                let bare_entry = matches!(matched, "per accedere" | "para entrar");
                let trailing_dest = bare_entry && !low[ends..].is_empty() && !low[ends..].starts_with(|c: char| !c.is_alphanumeric()) && !LANGS.iter().flat_map(|l| l.is).any(|is| word_at(ends) == *is);
                let besides = ends > at && (trailing_dest || matches!(word_at(ends), "and" | "or" | "und" | "oder" | "et" | "ou" | "y" | "o" | "e"));
                is_verb && !said_not && !NOTHING.contains(&verb) && (ends == at || besides)
            })
        })
    }

    /// Whether the line starts by telling to type the code already given, to sign in and for nothing else.
    fn tells_to_sign_in(&self) -> bool {
        self.any(0, self.lang.tells).is_some_and(|on| {
            let ends = self.closed(on);
            ends > on && self.ends(ends)
        })
    }

    /// Past every purpose and time at a place, and whether at least one explicit sign-in purpose matched.
    fn closed_signin(&self, mut at: usize) -> (usize, bool) {
        let mut explicit = false;
        for _ in 0..4 {
            match self.purpose(at).map(|(end, _, exp)| (end, exp)).or_else(|| self.time(at).map(|end| (end, false))) {
                Some((end, exp)) if end > at => {
                    at = end;
                    explicit |= exp;
                }
                _ => break,
            }
        }
        (at, explicit)
    }

    /// Past every purpose and time at a place.
    fn closed(&self, at: usize) -> usize {
        self.closed_signin(at).0
    }

    /// Past "within 10 minutes", "dans les 10 prochaines minutes", "antes de que pasen 15 minutos",
    /// or a parenthetical expiry "(expires in 10m)".
    fn time(&self, at: usize) -> Option<usize> {
        let low = &self.line.low;
        if let Some(rest) = low[at..].strip_prefix('(')
            && let Some(close) = rest.find(')')
            && close <= 48
        {
            let inner = &rest[..close];
            let starts_expiry = ["expires in ", "valid for ", "good for ", "works for ", "it works for ", "active for ", "expires after "].iter().any(|p| inner.starts_with(p));
            if starts_expiry && inner.bytes().any(|b| b.is_ascii_digit()) {
                return Some(self.blank(at + 1 + close + 1));
            }
        }
        let on = self.any(
            at,
            &[
                "within", "within the next", "in the next", "before it expires in", "innerhalb von", "innerhalb der nächsten", "dans les", "en", "en los próximos", "antes de que pasen", "entro", "em", "em até", "dentro de",
                "nos próximos",
            ],
        )?;
        let digits = low[on..].bytes().take_while(u8::is_ascii_digit).count();
        let mut word = self.blank(on + digits);
        // "dans les 10 prochaines minutes"
        if let Some(after_next) = self.any(word, &["prochaines", "prochains"]) {
            word = after_next;
        }
        let end = word + low[word..].find(|c: char| !c.is_alphabetic()).unwrap_or(low.len() - word);
        let unit = &low[word..end];
        let is_unit = unit == "m" || ["min", "sek", "sec", "seg", "hour", "stund", "heure", "hora", "or"].iter().any(|u| unit.starts_with(u));
        ((1..=3).contains(&digits) && is_unit).then(|| self.blank(end))
    }

    /// Where a sentence starts: the line, after a full stop, and after a greeting or a purpose ("To sign
    /// in, enter ..."). One in quotation marks has none.
    fn starts(&self) -> Vec<usize> {
        let low = &self.line.low;
        let mut starts = Vec::new();
        if self.line.announced {
            return starts;
        }
        if self.line.opens {
            let first = low.len() - low.trim_start_matches(|c: char| !c.is_alphanumeric() && !QUOTES.contains(&c)).len();
            starts.push(first);
            // Subject prefixes like "[Harbor] One-time access code 61839402" (only the sender's own name,
            // never arbitrary tags like "[TEST]") or "Sign in to Harbor — code 59204" (only when the prefix
            // names the sender or speaks of signing in).
            if self.is_subject {
                if let Some(rest) = low.strip_prefix('[')
                    && let Some(close) = rest.find(']')
                    && self.non_generic_name(1).is_some_and(|end| end >= 1 + close)
                {
                    let after = self.blank(1 + close + 1);
                    if after < low.len() {
                        starts.push(after);
                    }
                }
                for sep in [" — ", " – "] {
                    if let Some(pos) = low.find(sep) {
                        let prefix = low[..pos].trim();
                        let ok = speaks_of_signing_in(prefix) || self.non_generic_name(first).is_some_and(|end| end >= pos);
                        if ok {
                            let after = self.blank(pos + sep.len());
                            if after < low.len() {
                                starts.push(after);
                            }
                        }
                    }
                }
            }
        }
        starts.extend(low.match_indices(' ').filter(|&(at, _)| ends_a_sentence(&low[bound(low, at.saturating_sub(24))..at])).map(|(at, _)| at + 1));
        let after: Vec<usize> = starts
            .iter()
            .filter_map(|&at| {
                let comma = at + low[at..bound(low, at + 120)].find(", ")?;
                let greets = low[at..comma].split(' ').count() <= 3 && GREETINGS.iter().any(|w| self.eat(at, w).is_some()) && !low[at..comma].contains(|c: char| !c.is_alphabetic() && c != ' ');
                let leads = ["if this was you", "if this is you", "if it was you"].contains(&&low[at..comma]);
                let closed = self.closed(at);
                // Allow a leading purpose with an optional date/time tail before the comma
                // ("Para completar el inicio de sesión en tu banca digital el 25/12/2026 a las 16:04, introduce ...").
                let purpose_then_time = closed > at && closed < comma && looks_like_date_time(&low[closed..comma]);
                (greets || leads || closed == comma || purpose_then_time).then_some(comma + 2)
            })
            .collect();
        starts.extend(after);
        // "Return to the browser tab and enter the 8-digit code 95041283..."
        // Track sentence boundaries and negations in a single linear pass across the line.
        if low.contains(" and ") {
            let mut cursor = 0usize;
            let mut has_neg = false;
            for (pos, _) in low.match_indices(" and ") {
                let chunk = &low[cursor..pos];
                let mut seg_start = 0usize;
                for (sp, _) in chunk.match_indices(' ') {
                    let abs = cursor + sp;
                    if ends_a_sentence(&low[bound(low, abs.saturating_sub(24))..abs]) {
                        has_neg = false;
                        seg_start = sp + 1;
                    }
                }
                if !has_neg && chunk[seg_start..].split(|c: char| !c.is_alphanumeric()).any(|w| NOTS.contains(&w)) {
                    has_neg = true;
                }
                let after_and = pos + 5;
                cursor = after_and;
                if !has_neg && self.any(after_and, self.lang.types).is_some() {
                    starts.push(after_and);
                }
            }
        }
        starts.sort_unstable();
        starts.dedup();
        starts
    }

    /// Forms 1 and 2: the number after its phrase (or a bare imperative with an explicit sign-in purpose).
    /// None: no such sentence. Some((None, _)): a number that is no code to offer.
    fn code_last(&self, start: usize) -> Option<(Option<String>, bool)> {
        let low = &self.line.low;
        // "Enter it below:\n392814" where the line or subject already mentions a code and speaks of signing in.
        if let Some(on) = self.any(start, self.lang.tells)
            && self.speaks
            && (self.calls_it || self.line.low.contains("code") || self.line.low.contains("código") || self.line.low.contains("codice"))
        {
            let mut at = on;
            let mut below = false;
            for _ in 0..4 {
                match self.purpose(at).map(|(e, nl, _)| (e, nl)).or_else(|| self.time(at).map(|e| (e, false))) {
                    Some((end, nl)) if end > at => {
                        at = end;
                        below |= nl;
                    }
                    _ => break,
                }
            }
            let sign = low[at..].chars().next().filter(|c| matches!(c, ':' | '：' | '=' | '.'));
            if below && sign.is_some() && self.blank(at + sign.map_or(0, char::len_utf8)) == low.len() {
                let next = self.next?.text;
                let (end, code) = code_at(next, 0)?;
                return Some((code.filter(|c| end == next.len() && c.bytes().all(|b| b.is_ascii_digit())), false));
            }
        }
        let told = self.any(start, self.lang.types);
        let opened = self.any(start, self.lang.opens);
        let opens_here = self.any(start, &["here is your", "here's your", "here’s your", "hier ist ihr", "hier ist dein", "voici votre", "voici ton", "aquí tienes tu", "ecco il tuo", "ecco il suo", "aqui está o seu", "aqui está seu"]).is_some();
        let at = match told {
            Some(at) => self.any(at, THIS).unwrap_or(at),
            None => opened.unwrap_or(start),
        };
        // Bare "Code:" may be an error's.
        let named = self.phrase(at, told.is_some() || opened.is_some(), told.is_some());
        // Bare imperative verb directly before the code: "Use 482 913 to sign in to Harbor."
        if named.is_none()
            && self.short(at).is_none()
            && let Some(told_end) = told
            && !self.has_perm_id
            && let Some((end, code)) = code_at(self.line.text, told_end)
        {
            let on = self.blank(end);
            let (after, explicit) = self.closed_signin(on);
            if explicit && self.ends(after) {
                return Some((code.filter(|c| self.calls_it || c.bytes().all(|b| b.is_ascii_digit())), true));
            }
            return None;
        }
        // "Enter this code to sign in to Harbor:", "Use code 482917 to sign in.",
        // "Your code to sign in is 482913.", or under a strict sign-in subject ("Sign in to Harbor"),
        // "Your code is 482913." (digits only).
        let bare = named.is_none();
        let digits_only = bare || named.is_some_and(|(_, brand_short)| brand_short && !self.calls_it);
        let strict_login_subject = self.strict_login_subject && !self.is_subject;
        let short_end = self.short(at).filter(|&s_end| {
            if told.is_some() {
                if let Some((end, _)) = code_at(self.line.text, s_end) {
                    let (after, explicit) = self.closed_signin(self.blank(end));
                    return (explicit || (self.about && self.speaks)) && self.ends(after);
                }
                return (self.about && (self.closed(s_end) > s_end || self.line.speaks)) || self.closed_signin(s_end).1;
            }
            if opened.is_some() {
                if self.closed_signin(s_end).1 {
                    return true;
                }
                if strict_login_subject {
                    let after_name = self.name(s_end).unwrap_or(s_end);
                    let after_closed = self.closed(after_name);
                    return self.any(after_closed, self.lang.is).is_some()
                        || self.line.low[after_closed..].starts_with([':', '：', '=']);
                }
            }
            // Subject "Sign in to X — code 59204" (only after an em/en-dash with strict login subject).
            self.is_subject && start > 0 && self.strict_login_subject && code_at(self.line.text, s_end).is_some()
        });
        let phrase = named.map(|(end, _)| end).or(short_end)?;
        // "Enter verification code 482913" or "Use code 264815 to sign in" or subject "— code 59204".
        if told.is_some() && code_at(self.line.text, phrase).is_some() {
            return self.code_here(phrase).map(|c| (c.filter(|c| !digits_only || c.bytes().all(|b| b.is_ascii_digit())), digits_only));
        }
        if self.is_subject && code_at(self.line.text, phrase).is_some() {
            if let Some(Some(c)) = self.code_here(phrase) {
                return Some(((!digits_only || c.bytes().all(|b| b.is_ascii_digit())).then_some(c), digits_only));
            }
            return None;
        }
        let mut at = self.name(phrase).unwrap_or(phrase);
        let mut below = bare && !opened.is_some();
        for _ in 0..4 {
            match self.purpose(at).map(|(e, nl, _)| (e, nl)).or_else(|| self.time(at).map(|end| (end, false))) {
                Some((end, next_line)) if end > at => (at, below) = (end, below || next_line),
                _ => break,
            }
        }
        // Subject "Patient portal verification code (3751904)"
        if self.is_subject
            && low[at..].starts_with('(')
            && let Some((end, code)) = code_at(self.line.text, at + 1)
            && low[end..].starts_with(')')
            && self.ends(end + 1)
        {
            return Some((code.filter(|c| !digits_only || c.bytes().all(|b| b.is_ascii_digit())), digits_only));
        }
        let is = self.any(at, self.lang.is);
        at = is.unwrap_or(at);
        let sign = low[at..].chars().next().filter(|c| matches!(c, ':' | '：' | '='));
        // Allow a full stop before a standalone code on the next line (common in HTML code boxes),
        // only when the line tells the person to enter/use the code or points below.
        let dot_next = sign.is_none() && (told.is_some() || below || opens_here) && low[at..].starts_with('.') && self.blank(at + 1) == low.len();
        at = self.blank(at + sign.map_or(if dot_next { 1 } else { 0 }, char::len_utf8));
        if at == low.len() {
            let next = self.next?.text;
            let (end, code) = code_at(next, 0)?;
            return Some((code.filter(|c| end == next.len() && (!digits_only || c.bytes().all(|b| b.is_ascii_digit()))), digits_only));
        }
        if is.is_none() && sign.is_none() {
            return None;
        }
        // "The code below ...: 4821" and "your Harbor account: 4821" say another number.
        self.code_here(at).map(|code| (code.filter(|c| !below && (!digits_only || c.bytes().all(|b| b.is_ascii_digit()))), digits_only))
    }

    /// Form 3: the number opens the line.
    fn code_first(&self) -> Option<(Option<String>, bool)> {
        let (end, code) = code_at(self.line.text, 0)?;
        let after = self.blank(end);
        // "904182 — sign in to your Harbor workspace", "319482 — enter this on the Harbor login page",
        // or "482913 — your Harbor login code" (em/en-dash only; never plain ASCII '-' or ':').
        if !self.has_perm_id
            && self.speaks
            && let Some(dash) = ["—", "–"].iter().find(|d| self.line.low[after..].starts_with(**d))
        {
            let rest = self.blank(after + dash.len());
            if let Some(opened_end) = self.any(rest, self.lang.opens)
                && let Some((phrase_end, brand_short)) = self.phrase(opened_end, true, false)
            {
                let tail = self.name(phrase_end).unwrap_or(phrase_end);
                if self.ends(self.closed(tail)) {
                    let digits_only = brand_short && !self.calls_it;
                    return Some((code.filter(|c| !digits_only || c.bytes().all(|b| b.is_ascii_digit())), digits_only));
                }
            }
            let rest_after_tells = self.any(rest, self.lang.tells).unwrap_or(rest);
            let (tail, explicit) = self.closed_signin(rest_after_tells);
            // Also allow bare "sign in to ..." / "log in to ..." after the dash in subjects.
            let (tail, explicit) = if !explicit && self.is_subject {
                if let Some(p_after) = self.any(rest, &["sign in to", "log in to", "sign in", "log in"]) {
                    let place_end = self.place(p_after).or_else(|| self.name(p_after)).unwrap_or(p_after);
                    (self.closed(place_end), true)
                } else {
                    (tail, explicit)
                }
            } else {
                (tail, explicit)
            };
            if explicit && self.ends(tail) {
                return Some((code.filter(|c| self.calls_it || c.bytes().all(|b| b.is_ascii_digit())), true));
            }
        }
        let after_is_your = self.any(after, self.lang.is_your)?;
        let (phrase, digits_only) = match self.phrase(after_is_your, true, false) {
            Some((p, brand_short)) => (p, brand_short && !self.calls_it),
            None => {
                // "482913 is your code to sign in to Harbor."
                let s = self.short(after_is_your)?;
                let after_name = self.name(s).unwrap_or(s);
                if !self.closed_signin(after_name).1 {
                    return None;
                }
                (s, true)
            }
        };
        let at = self.name(phrase).unwrap_or(phrase);
        // Of anything else, it's a number at a code's place.
        Some((code.filter(|c| self.ends(self.closed(at)) && (!digits_only || c.bytes().all(|b| b.is_ascii_digit()))), digits_only))
    }

    /// The code at a place, if its sentence ends with it, or says what it's for and ends.
    fn code_here(&self, at: usize) -> Option<Option<String>> {
        let (end, code) = code_at(self.line.text, at)?;
        let on = self.blank(end);
        Some(code.filter(|_| self.ends(end) || self.ends(self.closed(on))))
    }

    fn ends(&self, at: usize) -> bool {
        let rest = self.line.low[at..].trim_start();
        rest.is_empty() || rest.strip_prefix(['.', '!', ';']).is_some_and(|r| r.is_empty() || r.starts_with(' '))
    }

    /// Past the phrase at a place, with the sender's name before a whole one or not.
    /// The bool is true when matched via `<Brand> code` (digits-only unless the subject calls it a code).
    fn phrase(&self, at: usize, opened: bool, told_verb: bool) -> Option<(usize, bool)> {
        let whole = |mut at: usize| {
            // The name once, before or after its kinds ("your temporary Harbor login code").
            let mut named = false;
            loop {
                if let Some(end) = self.any(at, self.lang.phrases).or_else(|| self.any(at, self.lang.shared).filter(|_| self.speaks)) {
                    return Some(end);
                }
                at = match self.any(at, self.lang.kinds) {
                    Some(on) => on,
                    None => self.name(at).filter(|_| !std::mem::replace(&mut named, true))?,
                };
            }
        };
        whole(at)
            .map(|end| (end, false))
            .or_else(|| self.short(at).filter(|_| opened && self.calls_it && self.speaks).map(|end| (end, false)))
            // "482917 is your Harbor code": only with a non-generic sender name AND either a strict login
            // subject, a following `told` line, a subject that calls it a code, or an explicit sign-in purpose
            // on the same line (never unlocked by a footer).
            .or_else(|| {
                if !opened {
                    return None;
                }
                let named_end = self.non_generic_name(at)?;
                let s_end = self.short(named_end)?;
                let after_name = self.name(s_end).unwrap_or(s_end);
                let line_explicit = self.closed_signin(after_name).1
                    || (told_verb && code_at(self.line.text, s_end).is_some_and(|(end, _)| self.closed_signin(self.blank(end)).1));
                let ok = self.strict_login_subject || self.told || (self.speaks && self.calls_it) || line_explicit;
                ok.then_some((s_end, true))
            })
    }

    /// Past the sender's name at a place, excluding generic words like "customer" or "support".
    fn non_generic_name(&self, at: usize) -> Option<usize> {
        self.names.iter().filter(|n| !GENERIC_NAMES.contains(&n.as_str())).filter_map(|n| self.eat(at, n)).max()
    }

    /// Past "code", with what may stand before it.
    fn short(&self, mut at: usize) -> Option<usize> {
        loop {
            if let Some(end) = self.any(at, self.lang.short) {
                return Some(end);
            }
            at = self.any(at, self.lang.kinds)?;
        }
    }

    /// Past a purpose, whether only the next line can hold the code after it, and whether it explicitly
    /// names signing in / a login place.
    fn purpose(&self, at: usize) -> Option<(usize, bool, bool)> {
        let one = |p: &&str| {
            let end = match p.split_once('@') {
                None => self.eat(at, p)?,
                Some((before, after)) => {
                    let on = self.eat(at, before.trim_end())?;
                    // Signing in is signing in, whatever the place is called.
                    let place = SIGNING_IN.iter().any(|w| p.starts_with(w)) || after.ends_with("page") || after.ends_with("screen") || after.ends_with("portal") || after.ends_with("window");
                    let try_end = |named: usize| if after.is_empty() { Some(named) } else { self.eat(named, after.trim_start()) };
                    self.name(on).and_then(try_end).max(place.then(|| self.place(on)).flatten().and_then(try_end))?
                }
            };
            // Unqualified "per accedere" / "para entrar" may only close a clause or precede "is", never a destination noun.
            if matches!(*p, "per accedere" | "para entrar") {
                let rest = &self.line.low[end..];
                let ok = rest.is_empty()
                    || rest.starts_with(|c: char| !c.is_alphanumeric())
                    || self.any(end, self.lang.is).is_some()
                    || self.time(end).is_some();
                if !ok {
                    return None;
                }
            }
            let explicit = EXPLICIT_SIGNIN.iter().any(|k| p.contains(k));
            Some((end, NEXT_LINE.iter().any(|w| p.contains(w)), explicit))
        };
        self.lang.purposes.iter().filter_map(one).max()
    }

    /// Past what a place to sign in to is called: up to six words with capitals, or of an account's kind.
    fn place(&self, at: usize) -> Option<usize> {
        const KINDS: &[&str] = &[
            "your", "the", "our", "account", "accounts", "portal", "workspace", "dashboard", "library", "online", "banking", "app", "website", "member", "customer", "patient", "student", "resident", "household", "campus", "billing", "client", "services", "web",
            "ihrem", "ihr", "deinem", "dem", "konto", "kundenkonto", "bürgerportal", "arbeitsbereich",
            "votre", "le", "la", "du", "compte", "espace", "l'espace", "l’espace", "portail", "scolaire", "client", "bancaire", "dossier",
            "tu", "el", "del", "cuenta", "portal", "escolar", "banca", "de", "il", "tuo", "al", "del", "sua", "seu", "o", "a", "do", "da", "conta", "aluno", "painel",
        ];
        let (mut on, mut capitals) = (at, false);
        for _ in 0..6 {
            let word = &self.line.text[on..on + self.line.text[on..].find(|c: char| !c.is_alphanumeric() && !matches!(c, '\'' | '’' | '&' | '-')).unwrap_or(self.line.text.len() - on)];
            let low_word = word.to_lowercase();
            let capital = word.starts_with(|c: char| c.is_uppercase() || c == '&');
            if word.is_empty() || !(capital || KINDS.contains(&low_word.as_str())) || word.bytes().filter(u8::is_ascii_digit).count() > 2 {
                break;
            }
            capitals |= capital || matches!(low_word.as_str(), "portal" | "portail" | "account" | "accounts" | "workspace" | "konto" | "compte" | "espace" | "cuenta" | "conta" | "bürgerportal");
            on = self.blank(on + word.len());
        }
        (on > at && capitals).then_some(on)
    }

    /// Past the sender's name at a place (including German compound hyphen: "Harbor-Anmeldecode").
    fn name(&self, at: usize) -> Option<usize> {
        self.names.iter().filter_map(|n| self.eat_name(at, n)).max()
    }

    fn eat_name(&self, at: usize, name: &str) -> Option<usize> {
        let rest = self.line.low[at..].strip_prefix(name)?;
        if let Some(after_dash) = rest.strip_prefix('-')
            && (after_dash.starts_with("anmeld") || after_dash.starts_with("bestätigung") || after_dash.starts_with("code") || after_dash.starts_with("login") || after_dash.starts_with("sicherheit"))
        {
            return Some(at + name.len() + 1);
        }
        (!rest.starts_with(|c: char| c.is_alphanumeric() || c == '-')).then(|| self.blank(at + name.len()))
    }

    /// Past the longest of these at a place.
    fn any(&self, at: usize, words: &[&str]) -> Option<usize> {
        words.iter().filter_map(|w| self.eat(at, w)).max()
    }

    fn eat(&self, at: usize, words: &str) -> Option<usize> {
        let rest = self.line.low[at..].strip_prefix(words)?;
        (!rest.starts_with(|c: char| c.is_alphanumeric() || c == '-')).then(|| self.blank(at + words.len()))
    }

    fn blank(&self, at: usize) -> usize {
        self.line.low.len() - self.line.low[at..].trim_start().len()
    }
}

/// After "to", no verb: "sent to your phone".
const TO_WHOM: &[&str] = &["you", "your", "yours", "this", "that", "these", "the", "our", "a", "an", "it", "us", "me", "my", "them", "him", "her", "any", "anyone", "all", "be", "do"];
/// Aims that say nothing about what the code is for.
const NOTHING: &[&str] = &[
    "protect", "keep", "help", "ensure", "prevent", "avoid", "request", "contact", "learn", "reply", "secure", "safeguard", "try", "ignore", "protéger", "garantir", "éviter", "proteger", "garantizar", "evitar", "proteggere", "garantire", "evitare",
    "contacter", "contactar", "contattare",
];
/// Whether a short tail between a purpose and a comma is just a date/time ("el 25/12/2026 a las 16:04").
fn looks_like_date_time(tail: &str) -> bool {
    const WORDS: &[&str] = &["on", "at", "utc", "am", "um", "uhr", "le", "à", "el", "a", "las", "il", "alle", "em", "às"];
    let mut saw_digit = false;
    for tok in tail.split_whitespace() {
        if tok.bytes().any(|b| b.is_ascii_digit()) {
            saw_digit = true;
            continue;
        }
        if !WORDS.contains(&tok) {
            return false;
        }
    }
    saw_digit
}

/// Substrings that mark a purpose as an explicit sign-in action or login UI destination (not generic nouns like "account" or "portal").
const EXPLICIT_SIGNIN: &[&str] = &[
    "sign in", "sign-in", "signing in", "log in", "log-in", "login", "logging in", "logging into",
    "verify your sign-in", "verify your login", "confirm your sign-in", "confirm your login",
    "anmeld", "einlogg",
    "connecter", "connexion", "authentification", "ouvrir votre session",
    "iniciar sesión", "inicio de sesión", "pantalla de acceso", "página de acceso", "ventana de acceso", "entrar en tu cuenta", "entrar a tu cuenta",
    "effettuare l'accesso", "effettuare l’accesso", "completare l'accesso", "completare l’accesso", "per l'accesso", "per l’accesso", "confermare l'accesso", "confermare il tuo accesso", "verificare il tuo accesso", "pagina di accesso", "schermata di accesso", "finestra di accesso", "accedere al tuo account", "accedere al tuo profilo",
    "fazer login", "concluir o login", "concluir seu login", "confirmar o login", "confirmar seu login", "tela de login", "página de login", "janela de login", "tela de acesso", "tela de entrada", "entrar na sua conta", "entrar na conta",
];

/// What the purposes that sign in begin with.
const SIGNING_IN: &[&str] = &[
    "to sign in", "to log in", "to log into", "to continue signing in", "to continue logging in", "to finish signing in", "to finish logging in", "to complete your", "to verify your", "to confirm your", "to confirm this email address on your", "for the", "to access", "to open your", "and sign in", ", um sich", "ein, um sich",
    "um sich", "zur anmeldung", "für die anmeldung", "für ihre anmeldung", "für das", "für den login", "pour vous connecter", "pour accéder", "pour ouvrir", "pour finaliser votre connexion", "pour confirmer votre connexion", "pour valider votre connexion", "pour valider votre authentification", "sur la page de connexion",
    "para iniciar sesión", "para acceder", "para entrar", "para completar tu inicio", "para completar el inicio", "en la pantalla de inicio de sesión",
    "per accedere", "per aprire", "per completare l'accesso", "per completare il login", "para acessar", "para concluir", "na tela de acesso", "ao", "no", "na",
];

/// In a purpose: the code is on the next line, and a number on this one is an account's.
const NEXT_LINE: &[&str] = &["below", "account", "ci-dessous", "compte", "cuenta", "qui sotto", "abaixo", "conta "];

const QUOTES: &[char] = &['>', '"', '\'', '“', '”', '„', '‘', '’', '«', '»', '‹', '›', '「', '『', '<'];

/// What is written in a code's place, and where it ends: the code, or None in its stead for one that isn't
/// offered. Nothing at all where no number stands.
///
/// A code is 4 to 8 digits, whole or in groups ("482 913", "48-29-13", "4 8 2 9 1 3", "G-482913"), or 5 to
/// 7 capitals and digits. Eight with letters, or any with letters and a hyphen, may be a device's; four
/// digits from 1900 to 2099 a year.
fn code_at(s: &str, at: usize) -> Option<(usize, Option<String>)> {
    // No code is as long as this: what is, is read no further.
    const LONGEST: usize = 24;
    let run = |at: usize| at + s[at..].bytes().take(LONGEST).take_while(u8::is_ascii_alphanumeric).count();
    let digits = |g: &str| g.bytes().all(|c| c.is_ascii_digit());
    let mut end = run(at);
    let mut groups = vec![&s[at..end]];
    let sep = s[end..].chars().next().filter(|c| matches!(c, ' ' | '-'));
    while let Some(sep) = sep
        && end - at < LONGEST
        && s[end..].starts_with(sep)
        && run(end + 1) > end + 1
        // After a space only digits go on: the next word doesn't.
        && (sep == '-' || (digits(groups[0]) && digits(&s[end + 1..run(end + 1)])))
    {
        groups.push(&s[end + 1..run(end + 1)]);
        end = run(end + 1);
    }
    let joined = groups.concat();
    let counted = joined.bytes().filter(u8::is_ascii_digit).count();
    let capitals = joined.bytes().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit());
    // Capitals alone may be a device's code too ("WDJB-MJHT").
    if counted == 0 && !(capitals && joined.len() >= 4) {
        return None;
    }
    let lens: Vec<usize> = groups.iter().map(|g| g.len()).collect();
    let year = joined.len() == 4 && (joined.starts_with("19") || joined.starts_with("20"));
    let code = match lens[..] {
        [4..=8] | [2, 2] | [2, 3] | [3, 2] | [3, 3] | [3, 4] | [4, 3] | [4, 4] | [2, 2, 2] if digits(&joined) && !year => Some(joined),
        [1, 1, 1, 1, ..] if lens.len() <= 8 && joined.len() == lens.len() && digits(&joined) => Some(joined),
        [5..=7] if capitals && counted >= 2 => Some(joined),
        [1, 4..=8] if groups[0] == "G" && sep == Some('-') && digits(groups[1]) => Some(groups[1].to_owned()),
        _ => None,
    };
    // Part of an address, a price, a longer number.
    let clean = s[end..].chars().next().is_none_or(|c| c == ' ' || (matches!(c, '.' | '!' | ';' | ',' | ')') && !s[end + 1..].starts_with(|c: char| c.is_alphanumeric())));
    Some((end, code.filter(|_| clean)))
}

// =============================================================================
// What an email's HTML shows
// =============================================================================

const SKIPPED_TAGS: &[&str] = &["style", "script", "head", "title", "noscript", "template"];
/// Tags that never have an end: hidden or not, there's nothing in them.
const VOID_TAGS: &[&str] = &["area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source", "track", "wbr"];
const BLOCK_TAGS: &[&str] = &[
    "p", "div", "h1", "h2", "h3", "h4", "h5", "h6", "table", "tr", "ul", "ol", "li",
    "blockquote", "section", "article", "header", "footer",
];
/// Converts HTML to visible plain text, dropping comments, `<style>`/`<script>`/`<head>`,
/// and elements hidden via CSS (`display:none`, `visibility:hidden`, `opacity:0`, `font-size:0`,
/// `max-height:0`) or the `hidden` attribute. Inline tags (`<span>`, `<b>`) stay joined so
/// split-digit markup (`<span>5</span><span>2</span>`) stays intact, while `<td>`/`<th>` emit
/// spaces so digit cells become `"7 4 1 9 0 5"`.
pub fn extract_visible_text(raw_html: &str) -> String {
    let html = cut(raw_html, HTML_MAX);
    let mut out = String::with_capacity(html.len() / 2);
    let mut rest = html;
    let mut skip_stack: Vec<String> = Vec::new();

    while let Some(lt) = rest.find('<') {
        if skip_stack.is_empty() {
            push_decoded(&mut out, &rest[..lt]);
        }
        rest = &rest[lt + 1..];
        if rest.starts_with("!--") {
            if let Some(end_comment) = rest.find("-->") {
                rest = &rest[end_comment + 3..];
                continue;
            }
            rest = "";
            break;
        }
        let Some(gt) = tag_end(rest) else {
            rest = "";
            break;
        };
        let raw_tag = &rest[..gt];
        rest = &rest[gt + 1..];

        let trimmed = raw_tag.trim();
        let closing = trimmed.starts_with('/');
        let after_slash = trimmed.trim_start_matches('/');
        let name_end = after_slash
            .find(|c: char| !c.is_ascii_alphanumeric())
            .unwrap_or(after_slash.len());
        let tag = after_slash[..name_end].to_ascii_lowercase();
        let attrs = &after_slash[name_end..];
        if tag.is_empty() {
            continue;
        }
        let self_closing = VOID_TAGS.contains(&tag.as_str());
        // A head may go without its end; the body then is.
        if tag == "body" && skip_stack.last().is_some_and(|top| top == "head") {
            skip_stack.clear();
        }

        if let Some(top) = skip_stack.last() {
            if !closing && !self_closing && *top == tag {
                skip_stack.push(tag);
            } else if closing && *top == tag {
                skip_stack.pop();
            }
            continue;
        }

        if !closing && !self_closing {
            if SKIPPED_TAGS.contains(&tag.as_str()) || tag_is_hidden(attrs) {
                skip_stack.push(tag);
                continue;
            }
            if BLOCK_TAGS.contains(&tag.as_str()) {
                out.push('\n');
            }
        } else if closing {
            if tag == "td" || tag == "th" {
                out.push(' ');
            } else if BLOCK_TAGS.contains(&tag.as_str()) {
                out.push('\n');
            }
        } else if tag == "br" {
            out.push('\n');
        }
    }
    if skip_stack.is_empty() {
        push_decoded(&mut out, rest);
    }
    tidy_lines(&out)
}

/// Where a tag ends: at the first ">" outside of quotation marks.
fn tag_end(rest: &str) -> Option<usize> {
    let mut quote = None;
    rest.char_indices().find_map(|(at, c)| {
        match (quote, c) {
            (None, '>') => return Some(at),
            (None, '"' | '\'') => quote = Some(c),
            (Some(q), _) if q == c => quote = None,
            _ => {}
        }
        None
    })
}

fn tag_is_hidden(attrs: &str) -> bool {
    let low = attrs.to_ascii_lowercase();
    if has_word(&low, "hidden") {
        // Standalone HTML `hidden` attribute (not inside a value like `overflow:hidden`).
        let mut from = 0;
        while let Some(at) = low[from..].find("hidden") {
            let at = from + at;
            let before = low[..at].chars().next_back();
            let after = low[at + 6..].chars().next();
            if before.is_none_or(char::is_whitespace)
                && after.is_none_or(|c| c.is_whitespace() || c == '=' || c == '/')
            {
                return true;
            }
            from = at + 6;
        }
    }
    let Some(style_at) = low.find("style") else {
        return false;
    };
    let compact: String = low[style_at..].chars().filter(|c| !c.is_whitespace()).collect();
    // "font-size:0", "0px" and "0em", not "0.9em".
    let zero = |property: &str| compact.match_indices(property).any(|(at, _)| compact[at + property.len()..].strip_prefix('0').is_some_and(|r| !r.starts_with(|c: char| c.is_ascii_digit() || c == '.')));
    compact.contains("display:none") || compact.contains("visibility:hidden") || ["opacity:", "font-size:", "max-height:"].iter().any(|p| zero(p))
}

fn push_decoded(out: &mut String, raw: &str) {
    let replaced = raw.replace(['\r', '\n', '\t', '\u{00a0}'], " ");
    let mut rest = replaced.as_str();
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        rest = &rest[amp..];
        let limit = bound(rest, 11);
        let decoded = rest[..limit].find(';').and_then(|semi| {
            decode_entity(&rest[1..semi]).map(|ch| (semi, ch))
        });
        if let Some((semi, ch)) = decoded {
            out.push(if ch == '\u{00a0}' { ' ' } else { ch });
            rest = &rest[semi + 1..];
        } else {
            out.push('&');
            rest = &rest[1..];
        }
    }
    out.push_str(rest);
}

fn decode_entity(name: &str) -> Option<char> {
    Some(match name {
        "nbsp" => ' ',
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" => '\'',
        "mdash" => '—',
        "ndash" => '–',
        "rsquo" => '’',
        "lsquo" => '‘',
        "rdquo" => '”',
        "ldquo" => '“',
        "szlig" => 'ß',
        "auml" => 'ä',
        "ouml" => 'ö',
        "uuml" => 'ü',
        "Auml" => 'Ä',
        "Ouml" => 'Ö',
        "Uuml" => 'Ü',
        "eacute" => 'é',
        "egrave" => 'è',
        "ecirc" => 'ê',
        "agrave" => 'à',
        "aacute" => 'á',
        "acirc" => 'â',
        "atilde" => 'ã',
        "ccedil" => 'ç',
        "iacute" => 'í',
        "igrave" => 'ì',
        "ntilde" => 'ñ',
        "oacute" => 'ó',
        "ograve" => 'ò',
        "ocirc" => 'ô',
        "otilde" => 'õ',
        "uacute" => 'ú',
        "ugrave" => 'ù',
        _ => {
            let n = name.strip_prefix('#')?;
            let cp = match n.strip_prefix(['x', 'X']) {
                Some(hex) => u32::from_str_radix(hex, 16).ok()?,
                None => n.parse().ok()?,
            };
            char::from_u32(cp)?
        }
    })
}

fn tidy_lines(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut blank = 0usize;
    for line in text.split('\n') {
        let collapsed = line.split_whitespace().collect::<Vec<_>>().join(" ");
        if collapsed.is_empty() {
            blank += 1;
            continue;
        }
        if !out.is_empty() {
            out.push_str(if blank > 0 { "\n\n" } else { "\n" });
        }
        blank = 0;
        out.push_str(&collapsed);
    }
    out
}

// =============================================================================
// Text
// =============================================================================

fn lowercase_same_offsets(s: &str) -> String {
    if s.chars().all(|c| c.len_utf8() == c.to_lowercase().map(char::len_utf8).sum::<usize>()) {
        s.to_lowercase()
    } else {
        s.to_ascii_lowercase()
    }
}

fn cut(s: &str, max: usize) -> &str {
    &s[..bound(s, max)]
}

fn bound(s: &str, at: usize) -> usize {
    let mut at = at.min(s.len());
    while at > 0 && !s.is_char_boundary(at) {
        at -= 1;
    }
    at
}

fn word_boundary(hay: &str, start: usize, end: usize) -> bool {
    let before = hay[..start].chars().next_back().is_none_or(|c| !c.is_alphanumeric());
    let after = hay[end..].chars().next().is_none_or(|c| !c.is_alphanumeric());
    before && after
}

fn has_word(hay: &str, needle: &str) -> bool {
    let mut from = 0;
    while let Some(rel) = hay[from..].find(needle) {
        let at = from + rel;
        if word_boundary(hay, at, at + needle.len()) {
            return true;
        }
        from = at + hay[at..].chars().next().map_or(1, char::len_utf8);
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn harbor() -> Input<'static> {
        Input { from_name: Some("Harbor"), from_addr: Some("auth@mail.harbor.example"), authenticated_domain: Some("harbor.example"), ..Input::default() }
    }

    fn ask(subject: &str, text: &str) -> Option<String> {
        // Not `popup_code`, which would hide a panic.
        read_code(&Input { subject, text, ..harbor() })
    }

    fn ask_html(subject: &str, text: &str, html: &str) -> Option<String> {
        read_code(&Input { subject, text, html: Some(html), ..harbor() })
    }

    /// Every one at once, so that a red run says all there is.
    fn all(cases: &[(&str, &str, Option<&str>)]) {
        let off: Vec<_> = cases.iter().filter_map(|&(subject, text, right)| {
            let found = ask(subject, text);
            (found.as_deref() != right).then(|| format!("{found:?} for {right:?}: {subject} / {text}"))
        }).collect();
        assert!(off.is_empty(), "{}", off.join("\n"));
    }

    const LOGIN: &str = "Your Harbor login code";

    #[test]
    fn the_sentences_that_give_a_code() {
        all(&[
            (LOGIN, "Your login code is 482913. It expires in 10 minutes.", Some("482913")),
            (LOGIN, "Your Harbor verification code is:\n\n482913\n\nExpires in 10 min.", Some("482913")),
            (LOGIN, "Verification code: 2748", Some("2748")),
            (LOGIN, "Security code = 482-913", Some("482913")),
            (LOGIN, "Your 6-digit one-time sign-in code for Harbor is 48 29 13", Some("482913")),
            (LOGIN, "Hi Tessa, your one-time login code is K7Q2MX.", Some("K7Q2MX")),
            (LOGIN, "To sign in, enter this verification code:\n5 9 3 0 1 7", Some("593017")),
            (LOGIN, "Enter verification code 482 913 to continue signing in.", Some("482913")),
            (LOGIN, "Use the code below to sign in to your Harbor account:\n\n**482913**", Some("482913")),
            (LOGIN, "Your verification code is G-482913.", Some("482913")),
            (LOGIN, "482913 is your Harbor sign-in code. It expires in 10 minutes.", Some("482913")),
            ("482913 is your Harbor login code", "It works for 10 minutes.", Some("482913")),
            ("Sign-in code: 482913", "It works for 10 minutes.", Some("482913")),
            (LOGIN, "Here’s your code: 482913", Some("482913")),
            (LOGIN, "🔐 Your code：　227733", Some("227733")),
            (LOGIN, "• Verification code: 482913", Some("482913")),
            (LOGIN, "Your one-time passcode is 482913.", Some("482913")),
            ("Ihr Bestätigungscode", "Bitte geben Sie den folgenden Bestätigungscode ein, um sich bei Harbor anzumelden:\n\n482913", Some("482913")),
            ("Ihr Bestätigungscode", "Ihr Bestätigungscode lautet: 482913\n\nDer Code ist 10 Minuten gültig.", Some("482913")),
            (LOGIN, "Your login code is 482913.\n\nOpen the member portal and enter it.", Some("482913")),
            ("Votre code de vérification", "Votre code de vérification pour vous connecter est : 482913.", Some("482913")),
            ("Tu código de verificación", "Tu código de acceso es 482913.", Some("482913")),
            // As well a door's.
            ("Tu código de acceso", "Tu código de acceso es 482913.", None),
            ("Il tuo codice di verifica", "Il tuo codice di verifica per accedere a Harbor è 482913.", Some("482913")),
            ("Seu código de verificação", "Seu código de verificação para entrar é: 482913.", Some("482913")),
        ]);
        let boxes = "<p>Verification code:</p><table><tr><td>7</td><td>4</td><td>1</td><td>9</td><td>0</td><td>5</td></tr></table>";
        assert_eq!(ask_html(LOGIN, "", boxes).as_deref(), Some("741905"));
        assert_eq!(ask_html(LOGIN, "", "<div style='display:none'>Login code: 998877</div><p>Your security code:</p><p><b>935-162</b></p>").as_deref(), Some("935162"));
    }

    /// What the readers of this file found, round after round: each gave somebody a wrong number once.
    #[test]
    fn what_once_gave_a_wrong_number() {
        for number in ["4821", "2026", "849201", "94107", "482 913"] {
            for text in [
                "Your one-time passcode for your card ending NN is on its way.", "Your verification code for Harbor NN is on its way.", "Your verification code NN is on its way.",
                "Your verification code was texted to\nNN", "**Your verification code:**\nNN Harbor Street", "Your verification code\nNN Main Street",
                "Your verification code is in the app.\n\nIf the code fails, quote this reference number:\nNN", "Your verification code is in the app.\n\nIf the code fails, quote this:\nNN",
                "If this code fails, quote:\nNN", "Your verification code is in the app.\n\nReference code:\nNN", "Your verification code is in the app.\n\nCustomer code: NN",
                "Never share your verification code with anyone.\nNN", "Enter this verification code with your customer number:\nNN", "Enter your verification code:\nNN is your customer number.",
                "We sent a verification code to your mobile: ****NN.", "We sent a verification code to your phone ending in: NN.", "Your one-time passcode for account: NN is on its way.",
                "Didn't get the verification code for Harbor? Text HELP to: NN", "Your verification code for order #: NN", "Your security code for the front door is NN.",
                "NN is your reference number for your verification code.", "NN is your reference for this login code", "NN is your old login code", "NN - Your Harbor verification code was sent by SMS.",
                "ID-NN - Reference for your verification code", "Your verification code for Harbor Bank Est NN was sent by SMS.", "A login code for Harbor looks like this: NN",
                "They write \"Your verification code is NN. Read it to us.\"", "“Your verification code is NN.” is what a scam says.", "Give the associate your pickup verification code:\n\nNN",
                "Your device authorization code is NN.", "Use this verification code to sign in on your TV: NN", "Enter this device\ncode: NN", "Your login code is NN.\n\nEnter it at harbor.example/device",
            ] {
                assert_eq!(ask("Your Harbor verification code", &text.replace("NN", number)), None, "{text} with {number}");
            }
        }
        all(&[
            ("Ihr Bestätigungscode", "Ihr Bestätigungscode wurde per SMS versendet. Kundennummer: 482913", None),
            ("Ihr Bestätigungscode", "Ihr Bestätigungscode für Kundennummer: 849201", None),
            ("[Harbor Support] 849201 - Login code not arriving", "We have your request.", None),
            ("Tu código de acceso para la puerta", "Tu código de acceso es 482913.", None),
            ("Confirm your email", "Your code: HELLO20 takes $20 off your first order", None),
            ("Confirm your email", "Welcome! Here is $20 for you.\n\nYour code:\n\nHELLO20", None),
            (LOGIN, "Your login code is 482913.\n\nVerification code: 918274", None),
            (LOGIN, "Your login code is 2026.", None),
        ]);
    }

    #[test]
    fn a_device_code_is_never_offered() {
        for code in ["W3K9-QT2F", "WDJB-MJHT", "W3K9QT2F", "K7Q-2MX", "M-482913", "AX-482913"] {
            assert_eq!(ask(LOGIN, &format!("Your login code is {code}.")), None, "{code}");
            assert_eq!(ask(LOGIN, &format!("Your login code:\n\n{code}\n\nVerification code: 482913")), None, "{code}");
        }
        assert_eq!(ask_html(LOGIN, "Your login code is 482913.", "<p>Your login code is 482913.</p><p>Enter this device<br>code on your TV.</p>"), None);
    }

    #[test]
    fn only_from_who_wrote_it() {
        let text = "Your login code is 482913.";
        for subject in ["Re: Your Harbor login code", "Fwd: Your Harbor login code", "RV: Tu código de acceso", "Tr : Votre code de connexion", "转发：Your Harbor login code", "[EXT] AW: Your Harbor login code", "Need your Harbor login code?"] {
            assert_eq!(ask(subject, text), None, "{subject}");
        }
        assert!(ask("Harbor: your login code", text).is_some(), "the sender's own name is no \"Re:\"");
        for old in ["> Hello\n\nYour login code is 482913.", "De: Harbor\n\nYour login code is 482913.", "---------- Forwarded message ---------\nYour login code is 482913.", "On Monday, Harbor wrote:\nYour login code is 482913."] {
            assert_eq!(ask(LOGIN, old), None, "{old}");
        }
        assert_eq!(ask_html(LOGIN, "", "<blockquote>Your login code is 482913.</blockquote>"), None);
        assert_eq!(read_code(&Input { subject: LOGIN, text, impostor: true, ..harbor() }), None);
        for proven in [None, Some("other.example"), Some("example")] {
            assert_eq!(read_code(&Input { subject: LOGIN, text, authenticated_domain: proven, ..harbor() }), None, "{proven:?}");
        }
        // Another name than the sender's own is no name here.
        assert_eq!(ask(LOGIN, "Your Kestrel login code is 482913."), None);
    }

    #[test]
    fn rejects_tempting_non_login_emails_and_abuse() {
        assert_eq!(ask("Your order #482913 is confirmed", "Sign in to track order #482913."), None);
        assert_eq!(ask("Need help with your verification code?", "Call our desk at 555-0199."), None);
        assert_eq!(ask("Login page maintenance notice", "Upgrading our verification code service in 2026."), None);
        assert_eq!(ask("Failed sign-in report", "Your sign-in attempt returned error code: 5004."), None);
        assert_eq!(ask("Q4 2026 login roadmap", "Review one-time code improvements for FY2026."), None);
        assert_eq!(ask("Your exclusive member code", "Log in and enter your code: 482910 at checkout for 15% off."), None);
        assert_eq!(ask("Updated Code of Conduct for 2026", "Sign in to acknowledge our code of conduct for 2026."), None);
        assert_eq!(ask("How two-factor verification codes protect you", "We send a verification code (for example, 123456)."), None);
        assert_eq!(ask("Check-in instructions for Pine Cabin", "The passcode for the front door is 482913."), None);
        assert_eq!(ask("Planning call on Friday", "Meeting ID: 881 2245 9012\nPasscode: 482913"), None);
        assert_eq!(ask("Security alert: New sign-in on Linux", "The verification code 482913 was used on a new device."), None);
        assert_eq!(ask("Sign in to Harbor", "Click https://harbor.example/auth?token=482913 to sign in."), None);
        assert_eq!(ask("Fwd: Your Harbor sign-in code", "Your sign-in code is 482913."), None);
        assert_eq!(ask("Re: Your Lumen verification code", "> Your verification code is 739204."), None);

    }

    /// Anybody can send any mail, and it is read on a thread the whole inbox waits for.
    #[test]
    fn no_character_anywhere_breaks_the_reading() {
        let mails = [
            ("Your Harbor code", "Here is your code: 482913\n\nDo not share it. Ref-4821, https://harbor.example/a?b=1"),
            ("Your Harbor login code", "Use G-482913 to sign in, or 48 29 13 or 5 9 3 0 1 7.\n\nW3K9-QT2F\n"),
            ("【あおば】認証コード", "認証コード：　482-913 です。\n確認番号\n\nK7Q2MX\n"),
        ];
        let html = "<p hidden style='x'>a</p><p>Your code:&nbsp;<b>482913</b>&#8217;</p><!-- b --><br/>";
        let odd = ['’', '\u{3000}', '•', '🔐', 'İ', 'é', '\u{301}', '\u{a0}', '&', '<'];
        let put = |s: &str, at: usize, c: char| format!("{}{c}{}", &s[..at], &s[at..]);
        let read = |subject: &str, text: &str, html: Option<&str>| {
            let _ = read_code(&Input { subject, text, html, ..harbor() });
        };
        for c in odd {
            for (subject, text) in mails {
                subject.char_indices().for_each(|(at, _)| read(&put(subject, at, c), text, None));
                text.char_indices().for_each(|(at, _)| read(subject, &put(text, at, c), None));
            }
            html.char_indices().for_each(|(at, _)| read(mails[0].0, "", Some(&put(html, at, c))));
        }
    }

    /// The last look's, each with the number it gave.
    #[test]
    fn what_the_last_look_found() {
        let mut off = Vec::new();
        for (subject, text) in [
            ("Your Harbor login details", "Your customer number is 849201. Use 849201 to log in. / Choose a password at your first login."),
            ("Sign in to Harbor", "Your member ID is 482913. Use 482913 to sign in to Harbor."),
            ("Sign-in code: 482913", "Please enter 918274 on the sign-in page."),
            ("Sign-in code: 482913", "Please enter 918 274 on the sign-in page."),
            ("Sign-in code: 482913", "Please enter K7Q2MX on the sign-in page."),
            (LOGIN, "Your login code is 482913. / Open streambox.example/tv8 and enter it."),
            (LOGIN, "Your login code is 482913. / Open https://www.shopbox.example/code and enter it."),
            (LOGIN, "Your login code is 482913. / Open harbor.example/mytv."),
            (LOGIN, "Your login code is 482913. / Open streambox.example/begin."),
            (LOGIN, "Your login code is 482913. / Share it with the delivery agent."),
            (LOGIN, "Your login code is 482913. / Show it at the front-door."),
            (LOGIN, "Your login code is 482913. / Bon d'achat."),
            ("Harbor login verification notice", "Watch out for scams. / Fraudsters send \"Hello! Your verification code is 482913. Do not reply.\""),
            (LOGIN, "This is a sample. / Your login code is 482913."),
            ("Confirm your Harbor wall display sign-in", "A kitchen display is waiting to sign in to your account. / Security code: 603948 / Check that it shows the exact same 6 digits, then tap 'Yes, approve'. You do not need to type this number anywhere."),
            (LOGIN, "Your login code is 482913. / Tap approve if it matches."),
            (LOGIN, "Your login code is 482913. / Then select Approve."),
            (LOGIN, "Your login code is 482913. / Go to https://activate.harbor.example and enter it."),
            (LOGIN, "Your login code is 482913. / Go to activate.harbor.example."),
        ] {
            off.extend(ask(subject, &text.replace(" / ", "\n\n")).map(|code| format!("{code}: {subject} / {text}")));
        }
        for href in ["https://streambox.example/tv8", "https://harbor.example/activate?x=1", "https://click.harbor.example/r?u=https%3A%2F%2Fstreambox.example%2Ftv8&k=2", "http://harbor.example/pair/", "harbor.example/device#a", "https://click.harbor.example/r?u=https%3A%2F%2Fharbor.example%2Factivate%3Fx%3D1", "https://harbor.example/devicelogin", "https://harbor.example/deviceauth?a=1", "https://harbor.example/tvsignin", "https://harbor.example/device-code",
            "https://harbor.example/start_device", "https://tv.harbor.example/start", "https://activate.harbor.example", "//activate.harbor.example", "//pair.harbor.example/x", "https://click.harbor.example/?u=https%253A%252F%252Fstreambox.example%252Ftv8", "https://click.harbor.example/r/https://tv.harbor.example"] {
            let text = "Your login code is 48291357.\n\nOpen our sign-in page.";
            let html = format!("<p>Your login code is 48291357.</p><p>Open our <a class=x href=\"{href}\">sign-in page</a>.</p>");
            off.extend(ask_html(LOGIN, text, &html).map(|code| format!("{code}: a link to {href}")));
        }
        assert!(off.is_empty(), "{}", off.join("\n"));
        // The same without them, or this tests nothing.
        assert_eq!(ask("Sign-in code: 482913", "It works for 10 minutes.").as_deref(), Some("482913"));
        assert_eq!(ask_html(LOGIN, "", "<p>Your login code is 48291357.</p><p>Open our <a href=\"https://harbor.example/login?code=48291357\">sign-in page</a>.</p></code></link>").as_deref(), Some("48291357"));
        for href in ["https://harbor.example/auth/magic-link?token=a", "https://harbor.example/repair", "https://harbor.example/verify?device=web&tv=1", "https://click.harbor.example/r?u=https%3A%2F%2Fharbor.example%2Flogin%3Fx%3D1"] {
            let html = format!("<style>.device{{max-device-width:480.5px}} a.tv{{}}</style><meta content=\"width=device-width, initial-scale=1.0\"><p>Your login code is 48291357.</p><p>Open our <a href=\"{href}\">sign-in page</a>.</p>");
            assert_eq!(ask_html(LOGIN, "", &html).as_deref(), Some("48291357"), "{href}");
        }
    }

    /// The third round's, each with the number it gave. `/` stands for a new paragraph, `|` for a new line.
    #[test]
    fn what_the_closed_list_still_let_through() {
        let mut off = Vec::new();
        for (from, subject, text) in [
            ("Harbor", LOGIN, "Use the code below to sign in to your Harbor account: 849201 / 482913"),
            ("Support Team", LOGIN, "Your login code is in the Harbor app. / Support code: 849201"),
            ("Customer Support", "Your Harbor verification code", "Your customer code is 482913."),
            ("Customer", "Your Harbor verification code", "Your customer code is 482913."),
            ("Harbor", LOGIN, "Your security code is 482913. / Type it in at the front door."),
            ("Harbor", LOGIN, "Your one-time password is 482913. / Give it to the driver with your parcel."),
            ("Harbor", LOGIN, "Your sign-in code is 482913. / Enter it on your TV."),
            ("Harbor", LOGIN, "Enter on your TV. / Your sign-in code is:|482913"),
            ("Harbor", LOGIN, "Your sign-in code is 482913. / Open harbor.example/link and enter it."),
            ("Harbor", LOGIN, "Your login code is 482913. It no longer works."),
            ("Harbor", LOGIN, "Your login code is 482913. It has expired."),
            ("Harbor", "Ihr Anmeldecode", "Ihr Sicherheitscode lautet 482913. Geben Sie ihn an der Wohnungstür ein."),
            ("Harbor", "Ihr Anmeldecode", "Ihr Anmeldecode lautet 482913. / Geben Sie ihn auf dem Fernseher ein."),
            ("Harbor", "Votre code de connexion", "Votre code de sécurité est 482913. / Donnez-le au livreur de votre colis."),
            ("Harbor", "Votre code de connexion", "Votre code de connexion est 482913. / Saisissez-le sur votre téléviseur."),
            ("Harbor", "Tu código de verificación", "Tu código de acceso es 482913. / Márcalo en la puerta."),
            ("Harbor", "Tu código de verificación", "Tu código de acceso es 482913. / Úsalo en el portal."),
            ("Harbor", "Il tuo codice di verifica", "Il tuo codice di accesso è 482913. / Digitalo sul portone."),
            ("Harbor", "Seu código de verificação", "Seu código de acesso é 482913. / Mostre-o na retirada da encomenda."),
            ("Harbor", "Your question about your login code", "The reference number for your question about your|login code is 849201."),
            ("Harbor", LOGIN, "The reference number for your|login code is 849201."),
            ("Harbor", "Your one-time code from Harbor", "Your one-time code: SAVE20 / Take 20% off."),
            ("Harbor", "Your access code", "Your security code is 482913."),
            ("Harbor", LOGIN, "From Monday our emails look like this: / Your login code is 482913."),
            ("Harbor", "Re[2]: Your Harbor login code", "Your login code is 482913."),
            ("Harbor", "(External) Re: Your Harbor login code", "Your login code is 482913."),
            ("Harbor", "[Fwd: Your Harbor login code]", "Your login code is 482913."),
            ("Harbor", "> Sign-in code: 482913", "Hello."),
            ("Harbor", "Your Harbor two-factor code", "Backup recovery codes. / Your security code:|482913|918274"),
            ("Harbor", "Your Harbor two-factor code", "Your security code:|482913|918274"),
            ("Harbor", LOGIN, "Your login code is 482913. / Customer number / 849201"),
            ("Harbor", LOGIN, "Your login code is 482913. / Reference code: 849201"),
            ("Harbor", "Your Harbor verification code", "Error:|Code: 5004"),
            ("Harbor", "Your Harbor verification code", "Code: 482913"),
            ("Harbor", LOGIN, "\"Harbor login code: 482913. Never share.\""),
            ("Harbor", LOGIN, "Text, e.g. Verification code: 123456."),
            ("Harbor", LOGIN, "Zum Beispiel z. B. Your login code is 123456."),
            ("Harbor", LOGIN, "Hi — never read saying, your verification code is 482913."),
            ("Harbor", LOGIN, "Hi all who read this, your verification code is 482913."),
            ("Harbor", "Sign-in code: 482913", "Your new sign-in code is 918274."),
            ("Harbor", "ANMELDUNG SCHLIEẞFACH", "Ihr Sicherheitscode ist 482913."),
            ("Harbor", "Login İ", "Your verification code is 482913. / Leave it at the LOCKER."),
        ] {
            let text = text.replace(" / ", "\n\n").replace('|', "\n");
            let found = read_code(&Input { from_name: Some(from), subject, text: &text, ..harbor() });
            if let Some(code) = found {
                off.push(format!("{code}: {from}, {subject} / {text:?}"));
            }
        }
        for html in [
            "<div>Customer number</div><div>Login code</div><div>849201</div><div>482913</div>",
            "<table><tr><td>Customer number</td><td>Login code</td></tr><tr><td>849201</td></tr><tr><td>482913</td></tr></table>",
            "<div data-x=\"a>b\" style=\"display:none\"><p>Your login code is 482913</p></div>",
            "<p style=\"font-size:0\">Your login code is 482913</p>",
            "<p style='max-height:0'>Your login code is 482913</p>",
            "<p>From Monday it looks like this:</p><p>Your login code is 482913.</p>",
        ] {
            off.extend(ask_html(LOGIN, "", html).map(|code| format!("{code}: {html}")));
        }
        // The text and the HTML say two things.
        for html in ["<p>Your verification code for the front door is 482913.</p>", "<p>Your login code is in the app.</p>", "<p>Your login code is 918274.</p>"] {
            off.extend(ask_html(LOGIN, "Your login code is 482913.", html).map(|code| format!("{code}: two things: {html}")));
        }
        assert!(off.is_empty(), "{}", off.join("\n"));
    }

    /// The one wrong code that does harm: typed in on a device, it signs somebody else's in.
    #[test]
    fn a_code_to_type_in_on_a_device_is_none() {
        let mut off = Vec::new();
        for (subject, gives, tells) in [
            (LOGIN, "Your sign-in code is 482913.", vec!["Enter it on the device.", "Type this code on\nyour screen.", "Then enter the code at the console.", "Use it on another device.", "Enter this sign-in code on your device.", "Enter 482913 on your device.", "Return to your device and enter this code.", "Enter this code on your new device.", "Enter your sign-in code on the device.", "Enter this code:\n\n482913\n\non your device.", "On your hub's display:\n\nEnter this code.", "Go back to your Smart-TV.", "Go back to your device. Enter the code there.", "Entering this code pairs your kitchen speaker to your account.", "Enter this code on the other phone.", "Sharing this code gives another handset access to your chats.", "P.S. This code authorizes your living-room projector.", "Put on your headset and type this code.", "Link a second phone with it.", "This code will connect your car.", "It activates your new tablet.", "Pair your device with this code.", "Use it in the plugin.", "Type this in your terminal.", "This is for your camera. Type the code there."]),
            ("Ihr Anmeldecode", "Ihr Anmeldecode lautet 482913.", vec!["Geben Sie ihn auf dem Gerät ein.", "Geben Sie den Code auf Ihrem Gerät ein.", "Gib diesen Code am Bildschirm ein.", "Geben Sie ihn auf dem anderen Gerät ein.", "Geben Sie den Code auf Ihrem Smart-TV ein.", "Tippen Sie ihn auf Ihrem Streaminggerät ein.", "Geben Sie ihn z. B. auf Ihrem Gerät ein.", "Dieser Code koppelt Ihren Lautsprecher.", "Der Code verbindet das Fahrzeug mit Ihrem Konto.", "Geben Sie ihn auf dem zweiten Telefon ein."]),
            ("Votre code de connexion", "Votre code de connexion est 482913.", vec!["Saisissez-le sur l'appareil.", "Saisissez-le sur l’appareil.", "Entrez ce code sur votre écran.", "Entrez le code sur l'autre appareil.", "Utilisez ce code de connexion sur votre nouvel appareil.", "Info : ce code sert à relier votre imprimante sans fil.", "Insérez-le sur votre montre.", "Ce code autorise votre enceinte.", "Ce code donne accès à un autre téléphone."]),
            ("Tu código de verificación", "Tu código de verificación es 482913.", vec!["Introdúcelo en el dispositivo.", "Introduce el código en tu dispositivo.", "Escríbelo en la pantalla.", "Introduce este código en otro dispositivo.", "Vuelve a tu dispositivo e introdúcelo.", "Este código vincula tu altavoz.", "El código autoriza tu impresora."]),
            ("Il tuo codice di verifica", "Il tuo codice di verifica è 482913.", vec!["Inseriscilo sul dispositivo.", "Inserisci il codice sul tuo dispositivo.", "Digitalo sullo schermo.", "Inserisci questo codice su un altro dispositivo.", "Torna al dispositivo e digita il codice.", "Questo codice abbina la tua stampante.", "Il codice collega il tuo orologio."]),
            ("Seu código de verificação", "Seu código de verificação é 482913.", vec!["Digite-o no dispositivo.", "Insira o código no seu aparelho.", "Digite este código na tela.", "Insira este código em outro dispositivo.", "Volte ao seu aparelho e digite o código.", "Este código vincula o seu carro.", "O código conecta sua impressora."]),
        ] {
            // The same without them is a code, or this tests nothing.
            for more in ["", "\n\nWe saw a new device. If this device isn't yours, ignore this email.", "\n\nYou're signing in on a new device.", "\n\nWe don't recognise this device. Enter the code to go on.", "\n\nYou're signing in on a new phone (Boston, USA). Enter the code to go on.", "\n\nIf the link doesn't work, copy the address.", "\n\nVerify your email and confirm your sign-in with it.", "\n\nYou can see your active devices in Settings.", "\n\nSign in: https://harbor.example/verify?step=2&code=x"] {
                if ask(subject, &format!("{gives}{more}")).as_deref() != Some("482913") {
                    off.push(format!("no code: {gives}{more}"));
                }
            }
            for tells in tells {
                off.extend(ask(subject, &format!("{gives}\n\n{tells}")).map(|_| format!("a code: {tells}")));
                off.extend(ask_html(subject, "", &format!("<p>{gives}</p><p>{}</p>", tells.replace('\n', "<br>"))).map(|_| format!("a code in HTML: {tells}")));
            }
        }
        assert!(off.is_empty(), "{}", off.join("\n"));
    }

    /// 16 KB of it on one line, read in every list.
    #[test]
    fn a_long_line_is_read_fast() {
        let start = std::time::Instant::now();
        for piece in ["otp for ", "Your code. ", "enter this code to sign in ", "enter it in the next 10 minutes ", "your one-time temporary ", "pin-", "a\n", "hi, ", "a, enter the code below to sign in to ", "482913 ", "4 ", "Code: 4821. ", "enter it on the ", "Your login code is 482913. ", "Your login code:\n482913\n\n", "code ", ". ", "tür-"] {
            let text = piece.repeat(BODY_MAX / piece.len());
            ask_html(LOGIN, &text, &text);
        }
        let name = "Harbor ".repeat(20_000);
        read_code(&Input { from_name: Some(&name), subject: LOGIN, text: "Your login code is 482913.", ..harbor() });
        assert!(start.elapsed().as_secs() < 5, "{:?}", start.elapsed());
        assert_eq!(ask(LOGIN, &format!("Your login code is 482913.\n{}", "a ".repeat(BODY_MAX))), None, "not all of it was read");
    }

    #[test]
    fn a_hidden_picture_hides_only_itself() {
        for html in [
            "<p>Hi</p><img style=\"display:none\" src=\"a.png\"><p>Your code: <b>482913</b></p>",
            "<html><head><meta charset=utf-8><title>Hi</title><body><p>Your code: <b>482913</b></p>",
        ] {
            assert_eq!(ask_html(LOGIN, "", html).as_deref(), Some("482913"), "{html}");
        }
        assert_eq!(extract_visible_text("<div style='display:none'/>482913</div>seen").trim(), "seen");
    }

    #[test]
    fn common_sentences_and_guards() {
        all(COMMON_SENTENCES);
        all(&[
            ("Sign in to Harbor", "Type 7194 into the sign-in box.", Some("7194")),
            ("Sign in to Harbor", "Enter the temporary code 6291847 in the login prompt to verify your identity. This code is valid for 8 minutes and can only be used once.", Some("6291847")),
            ("Your Harbor login code", "Your quick sign-in code is: 61 84", Some("6184")),
            ("Your Harbor login code", "Please enter 502-9183 on the sign-in page.", Some("5029183")),
            ("Your Harbor login code", "To complete your sign-in, enter the following 6-digit verification code on the login page:\n\n584719\n\nHarbor representatives will NEVER ask for this code.", Some("584719")),
            ("Connexion à Harbor", "Saisissez le code 729305 sur l'écran de connexion pour vous connecter.", Some("729305")),
            ("Iniciar sesión en Harbor", "Introduce el código 604821 en la pantalla de inicio de sesión.", Some("604821")),
            ("Entrar no Harbor", "Digite o código 852914 na tela de login para entrar.", Some("852914")),
            ("Anmeldung bei Harbor", "Ihr Code zur Anmeldung lautet 461920.", Some("461920")),
            ("Accedi a Harbor", "Il tuo codice per accedere è 306841.", Some("306841")),
            // Counter-examples that must stay None.
            ("[TEST] Your verification code is 195842", "Preview body: Your verification code is 195842.", None),
            ("File signed — verification code 684219", "Checksum verification code: 684219", None),
            ("Sign in to Harbor", "Use 482913 to sign in to Harbor. Or enter 918274.", None),
            ("Sign in to Harbor", "Your verification code is 482913.\nCode 2: 918274", None),
            ("Sign in to Harbor", "Use 482913 or 918274 to sign in to Harbor.", None),
            // Footers that mention signing in must never unlock referral, brand, or physical access codes.
            ("Invite friends to Harbor", "HARBR25 is your Harbor code.\n\nShare it with friends for $25 credit.\n\nLog in at harbor.example anytime.", None),
            ("Invite friends to Harbor", "482917 is your Harbor code.\n\nLog in at harbor.example anytime.", None),
            ("Your Harbor Gym membership", "Your access code is 482917.\n\nWelcome to Harbor Gym!\n\nManage your membership when you sign in at harbor.example.", None),
            ("Your Harbor membership", "Your access code is 482917.\n\nManage your membership when you sign in at harbor.example.", None),
            ("Ihr Zugangscode", "Ihr Zugangscode ist 482917.\n\nVielen Dank für Ihre Anmeldung.", None),
            ("Votre code d'entrée", "Votre code d'entrée est 482917.\n\nRetrouvez vos infos dans votre espace client.", None),
            ("Tu código de acceso", "Tu código de acceso es 482917.\n\nPreséntalo para ingresar al edificio.", None),
            ("Il tuo codice di accesso", "Il tuo codice di accesso è 482917.\n\nUsalo per accedere alla palestra.", None),
            ("Il tuo codice di accesso", "Il tuo codice di accesso è 482917.\n\nCon questo codice puoi accedere al circolo.", None),
            ("Seu código de entrada", "Seu código de entrada é 482917.\n\nMostre para entrar no evento.", None),
            ("Seu código de acesso", "Seu código de acesso é 482917.\n\nMostre para entrar no evento.", None),
            // Generic account/portal nouns are not explicit sign-in purposes for bare imperatives.
            ("Your Harbor welcome bonus", "Use 482917 for your Harbor account.\n\nEnjoy $25 credit when you sign in.", None),
            ("Your Harbor welcome", "Use 482917 for your Harbor account.\n\nSign in at harbor.example.", None),
            ("Your Harbor notice", "Enter 482917 on the portal.\n\nSign in at harbor.example for help.", None),
            // Dash-separated subject ticket numbers and error codes.
            ("849201 - Your Harbor verification code", "Your verification code was sent by SMS.", None),
            ("849201 - Sign in to Harbor", "We received your inquiry about signing in.", None),
            ("Sign in to Harbor - Code 5004", "The sign-in page is unavailable right now.", None),
            // Unusable or expired codes must stay rejected even with "be used".
            ("Your Harbor login code", "Your login code is 482917. It can no longer be used.", None),
            ("Your Harbor login code", "Your login code is 482917. It cannot be used anymore.", None),
            // Staff mention is only exempted for a negated ask/request disclaimer.
            ("Your Harbor verification code", "Your verification code is 482917. Share it with our agent for no delay.", None),
            ("Your Harbor verification code", "Your verification code is 482917. Share it with our representative without waiting.", None),
            // Two-code rejection for grouped codes and non-English alternatives.
            ("Your Harbor login code", "Your login code is 482-913.\n\n482-913 or 918-274", None),
            ("Connexion à Harbor", "Votre code de connexion est 482913. Ou utilisez 918274.", None),
            ("Anmeldung bei Harbor", "Ihr Anmeldecode lautet 482913. Oder nutzen Sie 918274.", None),
            // Venue/event entry codes in IT/PT must not trigger bare imperatives via footer login text.
            ("Seu convite", "Use 482917 para entrar no Teatro Municipal.\n\nFaça login em harbor.example para ver os detalhes.", None),
            ("Il tuo invito", "Usa 482917 per accedere a Villa Verde.\n\nEffettua il login su harbor.example per i dettagli.", None),
            // Leading negation before "and" must block the imperative split.
            ("Sign in to Harbor", "Never open an unknown link and enter 482917 on the sign-in page.", None),
        ]);
        // HTML code box whose introducing sentence ends with a full stop.
        let html_box = "<p>Enter the 6-digit code below in your browser to open your Harbor account.</p><div>741928</div>";
        assert_eq!(ask_html("Your Harbor verification code", "", html_box).as_deref(), Some("741928"));
    }
}
