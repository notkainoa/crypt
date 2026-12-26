//! Does this message need the person? Read sentence by sentence on this computer, with the reasons.
//!
//! A word such as "unauthorized" says nothing by itself: receipts, sign-in codes and newsletters
//! carry it in their small print. What makes an ask is somebody wanting something from *this*
//! person, that is still open, and that costs something if ignored. So the text is cut into
//! sentences, the footer and "if this wasn't you" sentences are set aside, and what is left is
//! weighed together with how the message was sent: to them or only copied, to one or to many, by
//! a person or in bulk.
//!
//! The points are set by hand and measured with `tests/sorting.rs`; nothing here is trained.

/// What is being asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Family {
    Payment,
    Approval,
    Security,
    Submission,
    Scheduling,
    Delivery,
    /// Something of theirs runs out: a domain, a policy, a permit.
    Renewal,
    Personal,
}

impl Family {
    /// Why it is in Needs you, for the list ([`PHRASE_MAX`]).
    pub fn why(self) -> &'static str {
        match self {
            Family::Payment => "Says you owe a payment",
            Family::Approval => "Asks for your approval or signature",
            Family::Security => "Reports a problem with your account",
            Family::Submission => "Asks you to send something in",
            Family::Scheduling => "Asks you to settle a time",
            // Something that waits to be fetched can be a pet's ashes, or flowers for a grave: no word here
            // may take it for a parcel.
            Family::Delivery => "Needs a look",
            Family::Renewal => "Runs out unless you act",
            Family::Personal => "Asks you to do or answer something",
        }
    }
}

/// One thing that counted for or against, in words a client can show. The list shows a phrase as
/// written up to [`PHRASE_MAX`] characters and drops a longer one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reason {
    pub code: &'static str,
    pub points: i32,
    pub phrase: &'static str,
}

pub const PHRASE_MAX: usize = 44;
/// How much of a message is read: a long letter many times over.
const READ_MAX: usize = 48 * 1024;

/// How the message reached the person.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Addressed {
    /// In To, with at most three others.
    Directly,
    /// In To, among many.
    Among,
    /// Only in Cc.
    Copied,
    /// Not named: a list, an alias or a blind copy.
    #[default]
    NotNamed,
}

/// What the reading goes by, besides the text.
#[derive(Clone, Copy, Debug, Default)]
pub struct Message<'a> {
    pub subject: &'a str,
    /// The visible text. What it quotes and its footer are left out here.
    pub text: &'a str,
    /// The text as it came, with what it quotes and passes on. Read only for a comment a tool passes
    /// on and for a forward somebody hands over. Empty when there is nothing more than `text`.
    pub whole: &'a str,
    /// The person's first name, to tell "Hi Nora," from "Hi Jordan,". Empty when unknown.
    pub first_name: &'a str,
    pub addressed: Addressed,
    /// Who else it was sent to: their name as written and their address. Empty when the reader is the
    /// only one in To, whoever has a copy. A name in the text is somebody else's only when it is one of
    /// theirs: the account may not know what the reader is called ("jellis", a nickname, a middle name).
    pub others: &'a [(&'a str, &'a str)],
    /// Typed by a person, as far as headers and address tell.
    pub human: bool,
    /// The person has written to this address, or in this conversation.
    pub known: bool,
    /// List-Unsubscribe, List-Id or Precedence: bulk. Not Feedback-ID, which receipts carry too.
    pub bulk: bool,
    /// A per-conversation reply address: a tracker or code host.
    pub threaded: bool,
    pub amount: bool,
    /// The deadline it states, and when it was sent (Unix ms).
    pub due_ms: Option<i64>,
    pub sent_ms: i64,
    /// It carries a one-time code: the person asked for it a minute ago.
    pub code: bool,
    /// It carries an invitation that wants an answer.
    pub invite: bool,
    /// The impostor guard warns about the sender (`Impostor::warns`: a look-alike domain, or a
    /// known name at a new address asking for money or a password): never a task, however it is
    /// worded. Its milder flags don't count. In particular, no authentication result on record
    /// means nobody knows, not that it failed: sync keeps a result only when something passed.
    pub impostor_warns: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Reading {
    pub family: Option<Family>,
    pub points: i32,
    /// Strongest first.
    pub reasons: Vec<Reason>,
    /// The sentence that asks, as the sender wrote it.
    pub quote: Option<String>,
    /// Somebody wrote to the reader in a tool that passed it on: a comment that mentions them, a
    /// reply to theirs. Asked or not, it isn't social noise.
    pub named: bool,
}

/// Whether a sender reads as one person: two to four words, one of them in the address before
/// the @ ("Sonia Park" at sonia@…), or its initial at a domain of their own (k@ for a Kim at
/// kimlee.example), or a name in another script. Never a role or a team.
pub fn is_person(name: &str, address: &str) -> bool {
    const ROLES: &[&str] = &[
        "support", "team", "billing", "service", "services", "care", "help", "desk", "office", "sales", "news", "alerts", "notifications", "accounts", "security", "orders", "info", "center", "centre", "store", "shop", "club", "bank",
        "inc", "llc", "ltd", "gmbh", "co", "customer", "member", "members", "updates", "delivery", "admin", "department", "clinic", "group",
    ];
    const BOXES: &[&str] = &["info", "hello", "team", "support", "contact", "office", "care", "service", "billing", "orders", "news", "sales", "admin", "noreply", "accounts", "help"];
    let Some((local, domain)) = address.rsplit_once('@') else { return false };
    let (local, domain) = (local.to_lowercase(), domain.to_lowercase());
    // A directory writes "Park, Sonia".
    let name = name.split(['(', '|']).next().unwrap_or("").to_lowercase();
    let name = match name.split_once(',') {
        Some((last, first)) if last.split_whitespace().count() == 1 && first.split_whitespace().count() == 1 => name.clone(),
        Some((before, _)) => before.to_owned(),
        None => name,
    };
    let words: Vec<&str> = name.split_whitespace().map(|w| w.trim_matches(|c: char| !c.is_alphanumeric())).filter(|w| !w.is_empty()).collect();
    const PROGRAMS: &[&str] = &[
        "noreply", "donotreply", "reply", "notification", "notifications", "notify", "automated", "mailer", "newsletter", "calendar", "jobs", "payroll", "receipts", "invoices", "invoice", "alerts", "updates", "system", "bot", "do", "no",
    ];
    if local.split(['.', '_', '-', '+']).any(|p| PROGRAMS.contains(&p)) || BOXES.contains(&local.as_str()) || words.iter().any(|w| ROLES.contains(w)) {
        return false;
    }
    if words.iter().any(|w| w.chars().any(|c| c.is_alphabetic() && !c.is_ascii() && c.to_lowercase().next().is_some_and(|l| l as u32 > 0x24F))) {
        return true;
    }
    let parts: Vec<&str> = local.split(['.', '_', '-']).collect();
    // uber@uber.example is the company; sonia@soniapark.example isn't.
    let label = domain.rsplit('.').nth(1).unwrap_or("");
    let in_box = words.iter().filter(|w| **w != label).any(|w| w.chars().count() >= 2 && (parts.contains(w) || (w.chars().count() >= 3 && local.contains(*w)) || parts.iter().any(|p| p.chars().count() >= 3 && w.starts_with(p))));
    let own_domain = local.chars().count() <= 2 && words.first().is_some_and(|w| local.starts_with(w.chars().next().unwrap_or(' '))) && words.iter().any(|w| w.chars().count() >= 3 && domain.contains(*w));
    // "Oskar" at oskar.b.1987@…: a private mailbox. A company has its name alone before the @.
    let private = words.len() == 1 && parts.len() + local.matches(|c: char| c.is_ascii_digit()).count() >= 2 && words[0] != label && (local.starts_with(words[0]) || parts.contains(&words[0]));
    private || (2..=4).contains(&words.len()) && (in_box || own_domain)
}

/// The points from which a message needs the person.
pub const NEEDS_YOU: i32 = 6;

impl Reading {
    /// Why it is in Needs you. A friend who wants their half back, or asks about a sofa, asks: what
    /// they wrote says it better than the kind does, and a client shows their sentence for "Asks …".
    pub fn why(&self) -> Option<&'static str> {
        let person = self.reasons.iter().any(|r| r.code == "person");
        self.family.map(|f| match f {
            Family::Payment if person => "Asks you to pay something",
            Family::Delivery if person => "Asks you about a delivery",
            f => f.why(),
        })
    }

    pub fn needs_you(&self) -> bool {
        self.family.is_some() && self.points >= NEEDS_YOU
    }

    /// Just under the line: it asks for something by a day. Not sure enough for Needs you, too much
    /// to be put away with the newsletters.
    pub fn may_need_you(&self) -> bool {
        self.family.is_some() && self.points == NEEDS_YOU - 1 && self.reasons.iter().any(|r| r.code == "request")
    }
}

struct Sentence<'a> {
    raw: &'a str,
    low: String,
    /// "If this wasn't you, …": about a case that may not apply.
    conditional: bool,
}

const FOOTER: &[&str] = &[
    "unsubscribe", "manage preferences", "email preferences", "notification settings", "you are receiving this", "you're receiving this", "you received this",
    "this email was sent to", "this message was sent to", "all rights reserved", "©", "confidentiality", "privacy policy", "view in browser", "legal & security", "legal notice",
    "intended only for", "intended solely for",
    // es, de, fr, pt, it, nl, ja, zh, ko
    "darse de baja", "cancelar suscripción", "aviso legal", "abbestellen", "impressum", "désabonner", "désinscrire", "mentions légales",
    "cancelar inscrição", "disiscriviti", "annulla iscrizione", "uitschrijven", "afmelden", "配信停止", "退订", "수신거부",
];
const CONDITIONAL: &[&str] = &["if ", "in case ", "should you ", "whether or not ", "didn't request", "did not request", "not you?", "wasn't you?", "don't recognize", "don't recognise",
    // es, de, fr, pt, it, nl, ja, zh, ko
    "si no ", "si usted ", "wenn sie ", "wenn du ", "falls ", "sollten sie ", "si vous ", "si tu ", "se não ", "se você ", "se non ", "se hai ", "als je ", "als u ",
    "心当たりのない", "如果您", "만약",
];

/// How a question starts when nobody bothers with a question mark.
const ASKING: &[&str] = &["any chance", "do you still", "did you still", "do you have", "do we have", "can we", "could we", "can i", "could i", "want me to", "would you mind", "does that work", "kannst du", "vc ainda",
    "did", "want to", "are you free", "did you get", "are we still", "is it ok", "is it okay",
];
const ASKING_ANYWHERE: &[&str] = &["want me to", "any chance i can", "any chance you", "any chance we", "do we have a", "could we shift", "can we shift"];
/// "If you have a moment, could you …" is a request with manners, not a condition.
const POLITE: &[&str] = &[
    "if possible", "if you can", "if you could", "if you have time", "if you get a", "if you don't mind", "if you're free", "if you are free", "if that works", "if it's not too", "if it isn't too", "if you're able",
    "si puedes", "si peux", "wenn du kannst", "wenn möglich", "se puder", "se puoi",
    "if you haven't already", "if you have not already", "if everything looks", "if it looks", "if you'd like to keep", "wenn du zeit hast", "wenn sie zeit haben", "si tu peux", "si vous pouvez", "si tienes un momento",
    "if you have a moment", "if you have a minute", "if you have a second", "if you have a sec", "if you have a chance",
];
/// Somebody wants something from the reader.
const REQUEST: &[&str] = &[
    "i need a decision", "we need a decision", "need your decision", "need an answer", "need a yes",
    "any chance you", "please reply with", "let me know if you'll", "let me know if it's ok", "your turn to", "just let me know which", "drop which", "please drop", "me avisa se",
    "could you", "can you", "would you", "will you be", "are you able", "are you still", "are you going to", "please reply", "please send", "please confirm", "please approve", 
    "please review", "please pay", "please complete", "please submit", "please choose", "please pick", "please return", "please provide", "please respond", "please call", "let me know which",
    "let me know what", "let me know when", "let me know whether", "let me know by", "need your", "needs your", "need you to", "waiting for you", "waiting on you", 
    "send it over", "send that over", "shoot it over", "drop them in", "which of those", "which one works", "works best for you", "what time",
    // es, de, fr, pt, it, nl, ja, zh, ko
    "¿puedes", "¿podrías", "¿puede", "por favor, confirma", "por favor confirma", "necesito que", "necesitamos que", "könntest du", "könnten sie",
    "können sie uns", "bitte bestätigen", "bitte senden sie", "bitte geben sie", "gib mir bescheid", "wir benötigen", "peux-tu", "pourrais-tu", "pouvez-vous",
    "pourriez-vous", "merci de confirmer", "veuillez confirmer", "veuillez nous", "dis-moi", "você pode me", "você poderia", "poderia confirmar",
    "por favor, confirme", "por favor confirme", "potresti", "può confermare", "per favore conferma", "fammi sapere", "la preghiamo di", "kun je", "kunt u", "zou je",
    "gelieve", "laat me weten", "お知らせください", "ご確認のうえ", "请确认", "请回复", "확인 부탁", "회신 부탁",
    "can everyone", "could everyone", "can you all", "waiting on your", "please sign",
    "please update your payment", "update your payment method", "update your payment details",
];
const REVIEW: &[&str] = &[
    "requested your signature", "document to sign", "ready for another pass", "required reviewer", "approve when ready", "is that accurate",
    "final sign-off", "sign-off needed", "need your sign-off", "give sign-off",
    "requested your review", "your review was requested", "requires your approval", "needs your approval", "need your approval", "awaiting your approval", "waiting for your approval",
    "your approval is", "written sign-off", "needs your signature", "your signature is", "signature requested", "ready for your signature", "waiting for your signature",
    "please sign", "please approve", "approve it", "requests access", "asked for access", 
    // es, de, fr, pt, it, nl, ja, zh, ko
    "tu aprobación", "su aprobación", "tu firma", "su firma", "pendiente de firma", "ihre freigabe", "deine freigabe", "ihre unterschrift", "bitte unterschreiben",
    "zur unterschrift", "votre signature", "votre accord", "votre approbation", "à signer", "sua aprovação", "la tua firma", "la sua firma",
    "la tua approvazione", "jouw goedkeuring", "uw handtekening", "ご署名", "ご承認", "请签署",
    "sign off on", "sign off before", "please sign off", "sign-off from you", "sign-off on", "your sign-off", "is requesting access", "is requesting your", "requesting access to", "your go-ahead", "once you sign off", "assigned you", "precisa da sua assinatura",
];
const OWED: &[&str] = &[
    "refused by your bank", "returned by your bank", "could not collect your payment", "couldn't collect your payment", "problem with your last payment", "problem with your payment", "tried to charge your card", "payment was refused", "payment was returned",
    "unable to bill", "unpaid patient balance", "balance due", "is not enabled on your account", "factura pendiente", "não conseguimos cobrar", "falha no pagamento", "da pagare", "完了できませんでした",
    "amount due", "balance due", "payment due", "payment is due", "now due", "past due", "overdue", "please pay", "please remit", "unpaid", "outstanding balance", "your half", "your share",
    "payment failed", "payment didn't go through", "payment did not go through", "couldn't process your", "could not process your", "unable to process your", "unable to charge", "was declined",
    "card declined", "update your payment", "wasn't included with",
    // es, de, fr, pt, it, nl, ja, zh, ko
    "pendiente de pago", "pago pendiente", "importe pendiente", "fecha límite de pago", "no se ha podido cobrar", "pago rechazado", "zahlbar bis", "bitte überweisen",
    "offener betrag", "offenen betrag", "offene rechnung", "zahlung fehlgeschlagen", "konnte nicht abgebucht", "reste à payer", "montant dû", "à régler", "date limite de paiement",
    "paiement refusé", "pagamento pendente", "valor em aberto", "pagamento recusado", "importo dovuto", "da pagare entro", "pagamento non riuscito", "openstaand bedrag",
    "te betalen", "betaling mislukt", "お支払い期限", "ご入金", "お振込", "付款截止", "待付款", "납부 기한", "결제 기한",
];
const SECURITY: &[&str] = &[
    "we locked", "we've locked", "account has been locked", "account is locked", "account locked", "temporarily locked", "we don't recognize", "we didn't recognize", "we did not recognize",
    "unrecognized device", "unusual sign-in", "unusual activity", "confirm this was you", "was this you", "did you make this", "review this activity",
    // es, de, fr, pt, it, nl, ja, zh, ko
    "actividad inusual", "inicio de sesión inusual", "verdächtige anmeldung", "ungewöhnliche anmeldung", "ungewöhnliche aktivität", "verdächtige aktivität", "connexion inhabituelle",
    "activité inhabituelle", "atividade incomum", "acesso suspeito", "accesso insolito", "attività sospetta", "ongebruikelijke aanmelding", "ongebruikelijke activiteit", "verdachte activiteit", "不審な", "异常登录", "비정상적인",
    "card has been blocked", "blocked your card", "card is blocked", "card stays blocked", "card is frozen", "card frozen", "frozen until", "blocked until",
    "suspicious sign-in", "suspicious login", "suspicious activity",
];
/// Done to the account by somebody who may not be its owner, or stopped until its owner acts. Said
/// outright, not in an "if this wasn't you" sentence.
const TAMPERED: &[&str] = &[
    "unexpected", "unrecognized", "unrecognised", "unfamiliar", "from outside", "detected in a public", "has been exposed", "were exposed", "on hold", "protective hold", "payouts paused", "are paused until",
    "requires verification", "verification needed", "we need you to verify", "failed sign-in attempts", "a request was submitted", "has been requested to change", "request to change",
];
const GUARDED: &[&str] = &[
    "account", "accounts", "sign-in", "sign in", "login", "log in", "password", "device", "card", "certificate", "token", "key", "access", "recovery", "payouts", "profile", "wallet", "credit", "bank", "secrets", "identity", "phone number", "email address",
];
const HAND_IN: &[&str] = &[
    "still incomplete", "form pending", "not yet received this form", "not yet received your",
    "due back",
    "hand in", "turn in", "complete the form", "complete your registration", "register by", "return the form", "send us your", "upload your", "still blank",
    "last one still", "last blank", "we haven't received your", "we have not received your", "have not submitted", "haven't submitted",
    "please submit", "submit your", "submit the", "submit a", "to submit", "fill in the", "fill in your", "fill out the", "fill out your", "missing submission",
];
const PICK_TIME: &[&str] = &[
    "work better for you", "pick a new time", "select a new appointment", "choose a new appointment", "accept or propose",
    "welcher termin", "termin ihnen passt", "termin dir passt", "quel créneau", "quelle date vous", "qué día te", "qué hora te", "quale orario",
    "which of those", "what time works", "which time", "which day", "pick a time", "choose a time", "open slots", "whichever window", "works best for you", "works for you", "works better", "are you free",
    "are you available", "rsvp by", "confirm your appointment", "confirm the time", "reschedule",
];
const PARCEL: &[&str] = &[
    "returned to sender", "return it to the sender", "returned to the sender", "return to sender", "couldn't deliver", "could not deliver", "unable to deliver", "delivery attempt", "collect it by", "pick it up by", "pick it up before", "collect it before",
    "customs charge", "customs fee", "address is incomplete",
    // es, de, fr, pt, it, nl, ja, zh, ko
    "no hemos podido entregar", "devuelto al remitente", "konnte nicht zugestellt", "zurück an den absender", "n'a pas pu être livré", "retourné à l'expéditeur",
    "não foi possível entregar", "devolvido ao remetente", "mancata consegna", "restituito al mittente", "niet bezorgd", "retour afzender",
    "find your address", "goes back to the sender", "go back to the sender", "sent back to the sender", "delivery is on hold", "tried to deliver", "attempted to deliver", "missed your delivery", "held by customs", "held in customs",
    "gate code",
];
/// Waiting somewhere: a problem only when it won't wait for long.
const HELD: &[&str] = &["is ready for you", "are ready for you", "we hold it until", "we'll hold it until", "we keep it until", "held at", "waiting at", "waiting for you at", "ready for pickup", "ready to collect", "ready for collection"];
/// It isn't done yet.
const BILLED: &[&str] = &["due date", "due by", "due on", "date due", "payment terms", "payable by", "zahlbar bis", "fällig am", "échéance", "vencimiento", "vencimento", "scadenza", "vervaldatum"];
const OPEN: &[&str] = &["unpaid", "overdue", "past due", "haven't received", "have not received", "still need", "still blank", "last blank", "not yet", "still missing", "missing", "incomplete", "awaiting", "wasn't included", "never saved"];
/// What happens if nobody acts.
const COST: &[&str] = &[
    "as soon as we have", "as soon as we receive", "as soon as you",
    "or it will", "or you will", "or your", "or we will", "so we don't have to", "to prevent", "to avoid", "before it stops", "so we can unlock", "para evitar", "pour éviter", "per evitare", "will be returned", "returned to the warehouse",
    "will be cancelled", "will be canceled", "will be suspended", "will be returned", "will be disconnected", "will be deleted", "will be removed", "will be locked", "will be paused",
    "will be released", "will lapse", "late fee", "lose access", "lose your place", "blocked on", "merge blocked", "holding the", "hold up", "otherwise", "before we can", "so i can", "so we can", "so we don't", "so i don't",
    // es, de, fr, pt, it, nl, ja, zh, ko
    "será cancelad*", "se cancelará", "de lo contrario", "wird storniert", "wird gesperrt", "andernfalls", "sera annulé", "sera suspendu", "sinon", "será cancelado",
    "caso contrário", "verrà annullat*", "altrimenti", "wordt geannuleerd",
    "account will be closed", "card will be closed", "late penalty", "late payment fee",
];
/// It is over, or was never the reader's to do.
const SETTLED: &[&str] = &[
    "no action", "nothing to do", "nothing you need to do", "nothing needed", "no need to", "nothing is due", "already paid", "paid in full", "scratch that", "ignore my last", "don't worry about",
    "you're all set", "you are all set", "thank you for your payment", "thanks for your payment", "is now closed", "never mind", "nevermind", "we've received your", "we have received your", 
    "don't have to do anything", "do not have to do anything", "nothing more needed", "no need to do anything",
    "don't need to", "do not need to", "removed you as", "total paid", "payment received", "just so you know", "for awareness",
    // es, de, fr, pt, it, nl, ja, zh, ko
    "no es necesario", "no tienes que hacer nada", "no hace falta", "ya está pagado", "keine aktion erforderlich", "nichts weiter tun", "müssen nichts",
    "bereits bezahlt", "betrag erhalten", "aucune action", "rien à faire", "déjà payé", "paiement reçu", "nenhuma ação", "não precisa", "pagamento recebido",
    "nessuna azione", "non devi fare nulla", "pagamento ricevuto", "geen actie", "hoeft niets", "betaling ontvangen", "お支払い済み", "无需操作", "已付款", "결제 완료",
    "no reply needed", "no reply is needed", "no reply necessary", "no need to reply", "has been resolved", "is resolved", "was resolved", "now resolved", "resolved:", "[resolved]", "payment went through", "went through on",
];
const AUTOMATIC: &[&str] = &["automatically", "autopay", "auto-pay", "direct debit", "card on file", "will charge your", "will be charged to", "we'll charge", "no payment is needed",
    // es, de, fr, pt, it, nl, ja, zh, ko
    "automáticamente", "domiciliación", "automatisch", "lastschrift", "abgebucht", "automatiquement", "prélèvement", "débito automático", "automaticamente", "addebito",
    "automatische incasso", "自動", "自动", "자동",
];
const MONEY: &[&str] = &["payment", "invoice", "bill", "balance", "charge", "card", "fee", "rent", "account", "total", "amount", "subscription", "subscriptions", "dues", "deposit", "tuition", "factura", "rechnung", "facture", "zahlung", "pago", "paiement", "pagamento", "betaling"];
/// "Auto-Pay Enrollment: NOT ENROLLED": the word is there, the payment isn't automatic.
const NOT_AUTOMATIC: &[&str] = &["not enrolled", "not set up", "isn't set up", "not on auto", "is off", "turned off", "set up auto", "enroll in auto", "sign up for auto", "switch to auto",
    "no tiene", "no está activ*", "non è attiv*", "nicht aktiv", "n'est pas actif", "n'est pas activé", "niet actief",
    "refused", "returned", "renewal is off", "said no",
    "failed", "declined", "konnte nicht", "couldn't", "could not", "unable to", "didn't go through", "no se ha podido", "refusé", "non riuscito",
    "expired", "expiring", "update your payment", "update your card", "has expired",
];
const OFFER: &[&str] = &[
    "% off", "save $", "save up to", "special offer", "limited time", "limited-time", "free shipping", "upgrade to", "upgrade now", "upgrade today", "claim your", "gift card",
    "donate", "pledge", "donation", "take our survey", "quick survey", "webinar", "early access", "shop now", "regularly $", "your cart", "free month", "book a demo", 
    // es, de, fr, pt, it, nl, ja, zh, ko
    "% de descuento", "descuento", "% rabatt", "% de réduction", "% de desconto", "desconto", "% di sconto",
    "sconto", "korting", "aanbieding", "割引", "优惠", "할인",
    "could win", "you win", "to win", "chip in", "free trial", "get the first", "grab it",
    "reward points", "points expire", "bonus points", "discount code", "founding",
];

/// Whether the text has one of these phrases as whole words, so that "points" isn't found in
/// "endpoints" nor "resolved" in "unresolved". A phrase ending in `*` may go on ("cancelad*"). Scripts
/// written without spaces have no word edges to check.
fn any(hay: &str, words: &[&str]) -> bool {
    words.iter().any(|w| has(hay, w))
}

fn has(hay: &str, phrase: &str) -> bool {
    let (word, open) = phrase.strip_suffix('*').map_or((phrase, false), |w| (w, true));
    let edged = |c: char| c.is_alphanumeric() && !spaceless(c);
    let (Some(first), Some(last)) = (word.chars().next(), word.chars().next_back()) else { return false };
    // `contains` is much the faster of the two, and nearly every phrase isn't there.
    hay.contains(word) && hay.match_indices(word).any(|(i, _)| {
        let before = hay[..i].chars().next_back().is_some_and(edged);
        let after = hay[i + word.len()..].chars().next().is_some_and(edged);
        !(edged(first) && before) && (open || !(edged(last) && after))
    })
}

/// Han, kana, Hangul and Thai.
fn spaceless(c: char) -> bool {
    matches!(c, '\u{0E00}'..='\u{0E7F}' | '\u{3040}'..='\u{30FF}' | '\u{3400}'..='\u{9FFF}' | '\u{AC00}'..='\u{D7AF}')
}

/// A subject that names a decision still open: "Owner approval needed", "awaiting Engineering
/// approval", "ready for signature", "2 pending seat requests". Tools write it as a noun, not as
/// a request. "Approved" and "signature received" are over.
fn wants_decision(low: &str) -> bool {
    const DECISION: &[&str] = &["approval", "approvals", "authorization", "authorisation", "signature", "sign-off", "consent", "access request", "access requests", "seat request", "seat requests"];
    const WANTED: &[&str] = &["needed", "required", "requested", "pending", "awaiting", "waiting", "ready for", "outstanding"];
    const OVER: &[&str] = &["received", "approved", "granted", "completed", "complete", "declined", "withdrawn", "expired", "no longer", "not required", "not needed", "no approval", "no signature"];
    // A courier wants a signature at the door.
    if any(low, &["delivery", "delivered", "parcel", "package", "shipment", "courier", "order"]) {
        return false;
    }
    any(low, DECISION) && any(low, WANTED) && !any(low, OVER)
}

/// Asks for a signature or a decision. "Please sign in" asks for neither.
fn asks_review(low: &str) -> bool {
    any(low, REVIEW) && !low.starts_with("completed:") && !any(low, &["auto-approve", "sign in", "sign-in", "sign up", "sign-up", "sign out"])
}

/// Something is lost, charged or decided when nobody acts: "slots that aren't chosen will be given
/// to others", "without it he can't come", "after that the ticket is worth nothing". Told by the
/// shape of the sentence, since every sender names its own loss.
fn loses(low: &str) -> bool {
    const RESULT: &[&str] = &["will", "lose", "loses", "given", "give", "offered", "offer", "closed", "stop", "stops", "becomes", "goes", "charge", "charged", "cost", "costs", "cancelled", "canceled", "towed", "can't", "cannot", "won't", "not", "nothing", "paused", "applies", "is added", "has to wait"];
    const DONE: &[&str] = &["paid", "chosen", "returned", "confirmed", "claimed", "collected", "signed", "renewed", "received", "answered", "submitted", "completed", "registered", "exchanged", "picked"];
    let words: Vec<&str> = low.split(|c: char| !c.is_alphanumeric() && c != '\'').filter(|w| !w.is_empty()).collect();
    let undone = words.iter().enumerate().any(|(i, w)| (*w == "not" || *w == "unless" || w.ends_with("n't")) && words[i + 1..words.len().min(i + 5)].iter().any(|x| DONE.contains(x)));
    if undone && any(low, RESULT) && !any(low, &["not yet"]) {
        return true;
    }
    let lapse = any(low, &["if you don't", "if you do not", "if it isn't", "if this isn't", "if that fails", "if this fails", "if it fails", "if we don't", "if we do not", "if we hear nothing"]);
    if lapse && any(low, RESULT) && !any(low, &["recognize", "recognise", "request", "want", "wish", "need", "like", "see", "know"]) {
        return true;
    }
    if any(low, &["after that", "from then on", "by then", "still there"]) && any(low, RESULT) {
        return true;
    }
    if any(low, &["without it", "without them", "without one", "without this", "without a", "without your", "without that"]) && any(low, &["can't", "cannot", "won't", "not", "couldn't"]) && !low.contains("couldn't have") {
        return true;
    }
    if any(low, &["until you", "until we hear", "until i hear", "until it is paid"]) && !any(low, &["until you're ready", "wait until you"]) {
        return true;
    }
    if any(low, &["fee", "fine", "storage", "penalty", "late return", "second refusal"]) && any(low, &["is added", "will be added", "can be given", "per day", "costs", "must charge", "will be charged", "is charged"]) {
        return true;
    }
    // "Pick a window, or the order will auto-cancel."
    if low.match_indices(" or ").any(|(i, _)| low[i + 4..].split_whitespace().take(7).any(|w| matches!(w, "will" | "won't"))) && !any(low, &["whether"]) {
        return true;
    }
    if low.contains("until ") && any(low, &["approves", "approve", "confirms", "confirm it", "declines"]) || any(low, &["automatically release", "automatically releases"]) {
        return true;
    }
    // "Claims with missing papers are closed after 30 days", "later comments cannot be taken into
    // account", "flats he cannot enter will be charged".
    if any(low, &["closed", "charged", "cancelled", "canceled", "deleted", "rejected", "refused", "disconnected", "suspended"]) && any(low, &["is", "are", "will be"]) && any(low, &["missing", "cannot", "can't", "late", "later", "unanswered", "incomplete", "do not hear", "don't hear", "no answer"]) {
        return true;
    }
    if low.starts_with("later ") && any(low, &["cannot", "can't", "will not", "won't"]) || any(low, &["cannot add anyone later", "can't add anyone later"]) {
        return true;
    }
    // "No size, no shirt."
    low.starts_with("no ") && low.contains(", no ")
}

/// Things that are kept up, and that end.
const KEPT: &[&str] = &["token", "domain", "certificate", "policy", "insurance", "registration", "passport", "licence", "license", "permit", "visa", "lease", "contract", "versicherung", "vertrag", "ausweis", "assurance", "contrat", "seguro", "verzekering"];

/// The part of a long sentence that asks, still word for word: "We don't want to leave it on the
/// wrong porch, so could you reply by Monday?" from "so could you". A list cuts a long line at its end.
fn asking_part(raw: &str) -> &str {
    const ROOM: usize = 90;
    const MAX_CHECKS: usize = 64;
    if raw.chars().count() <= ROOM {
        return raw;
    }
    let asks = |s: &str| {
        let low = s.to_lowercase().replace('\u{2019}', "'");
        any(&low, REQUEST) || asks_review(&low) || any(&low, WAITING) || asks_by_shape(&low) || (is_question(s, &low) && puts_it_to_you(&low))
    };
    let mut checked = 0;
    let mut words = 0usize;
    let mut prev_ws = true;
    for (i, c) in raw.char_indices().rev() {
        let after = &raw[i + c.len_utf8()..];
        let edge = matches!(c, ',' | ';' | ':' | '(') && after.starts_with(' ') || matches!(c, '\u{2014}' | '\u{2013}');
        // The latest part that still asks, and isn't only "please".
        if edge && words >= 4 {
            checked += 1;
            if asks(after) {
                return after.trim_start();
            }
            if checked >= MAX_CHECKS {
                break;
            }
        }
        let ws = c.is_whitespace();
        if !ws && prev_ws {
            words += 1;
        }
        prev_ws = ws;
    }
    raw
}

/// Silence will be taken for an answer.
const SILENCE: &[&str] = &[
    "if i don't hear", "if we don't hear", "if i do not hear", "if we do not hear", "if i haven't heard", "if we haven't heard", "if i hear nothing", "unless i hear", "unless we hear", "unless you say otherwise", "unless you tell",
    "if you don't reply", "if you do not reply", "if you don't answer", "if you do not answer", "if you don't respond", "if you do not respond", "until we hear from you", "until i hear from you", "until you reply", "until you answer", "until you confirm",
    "wenn ich nichts höre", "wenn ich nichts von", "ohne rückmeldung", "ohne ihre rückmeldung", "sans réponse", "sans nouvelles", "si no me dices", "si no recibimos",
];
/// What somebody the reader knows says when they can't go on without them. From a company or a
/// stranger the same words are only a manner of speaking.
const WAITING: &[&str] = &[
    "i just need", "you haven't submitted", "you haven't sent", "you haven't signed", "you haven't paid", "you haven't answered",
    "tell me", "i need to know", "you decide", "shout if", "send me", "send it to me", "could i get", "i need the", "i need a", "everyone except you", "in except you", "waiting for your", "wants your signature", "needs your", "just wants your",
    "sag mir", "sag bescheid", "dis-moi", "dime", "dimmi",
];
/// Somebody lacks something, and names it: "we need the serial number", "the tailor needs your size",
/// "everything except the invoice". Not what they themselves have to do ("we need to close early").
fn lacks(low: &str) -> bool {
    const LACK: &[&str] = &["need", "needs", "require", "requires", "lack", "lacks", "missing", "except", "brauchen", "brauche", "benötigen", "benötige", "necesitamos", "necesito", "precisamos", "preciso", "nodig"];
    let words: Vec<&str> = low.split(|c: char| !c.is_alphanumeric() && c != '\'').filter(|w| !w.is_empty()).collect();
    words.iter().enumerate().any(|(i, w)| {
        let no = i > 0 && (matches!(words[i - 1], "you" | "not" | "no" | "you'll" | "may" | "might") || words[i - 1].ends_with("n't"));
        // "Dafür brauchen wir Zugang": there the one who lacks it stands in between.
        let what = words.get(i + 1 + usize::from(matches!(words.get(i + 1), Some(&"wir" | &"ich")))).copied().unwrap_or("");
        LACK.contains(w) && !no && i > 0 && (matches!(what, "your" | "yours" | "the" | "a" | "an" | "one" | "two" | "access" | "from" | "ihre" | "ihren" | "ihr" | "deine" | "deinen" | "dein" | "zugang" | "tu" | "su" | "sua" | "seu" | "je" | "uw") || (what == "to" && words.get(i + 2) == Some(&"know")))
    })
}

/// An order by its shape: a bare verb at the start of a clause with its object after it ("leave a
/// key", "upload it here", "accept or decline"). No list of verbs: a noun is hardly ever followed by
/// "a", "it" or "your", and the words that are, are few.
fn bare_order(raw: &str) -> bool {
    const NOT_VERBS: &[&str] = &[
        "that", "this", "these", "those", "it", "he", "she", "they", "we", "you", "i", "and", "but", "or", "so", "if", "as", "at", "by", "for", "from", "in", "into", "of", "off", "on", "over", "to", "until", "with", "within", "without", "after", "before", "because", "since", "while",
        "when", "where", "what", "which", "who", "why", "how", "is", "are", "was", "were", "be", "has", "have", "had", "do", "does", "did", "will", "would", "can", "could", "may", "must", "should", "not", "also", "all", "both", "only", "just", "even", "still", "then", "than", "about", "during", "here", "there",
        "hope", "expect", "allow", "note", "give", "thank", "thanks", "enjoy", "see", "meet", "get", "save", "discover", "explore", "find", "read", "view", "watch", "listen", "shop", "win", "learn", "try", "visit", "follow", "say", "love", "like", "check", "use", "keep", "earn", "browse", "treat", "track", "unlike", "plus", "once", "per", "through", "despite", "between", "under", "whether",
    ];
    const OBJECTS: &[&str] = &["a", "an", "the", "it", "your", "yours", "them", "us", "me"];
    // A list of tips is advice.
    if raw.trim_start().starts_with(['-', '*', '\u{2022}', '\u{00B7}']) {
        return false;
    }
    raw.split([',', ';', ':', '\u{2014}']).any(|clause| {
        let words: Vec<String> = clause.split_whitespace().map(|w| w.trim_matches(|c: char| !c.is_alphanumeric()).to_lowercase()).filter(|w| !w.is_empty()).collect();
        let at = usize::from(words.first().is_some_and(|w| w == "please" || w == "then" || w == "just"));
        let (Some(verb), Some(next)) = (words.get(at), words.get(at + 1)) else { return false };
        let verbal = verb.len() >= 3 && verb.is_ascii() && (verb.len() == 4 || !["ing", "ed", "ly"].iter().any(|e| verb.ends_with(e))) && (!verb.ends_with('s') || verb.ends_with("ss")) && !NOT_VERBS.contains(&verb.as_str());
        verbal && (OBJECTS.contains(&next.as_str()) || (next == "or" && words.len() <= at + 9 && words.get(at + 2).is_some_and(|v| v.len() >= 3 && !NOT_VERBS.contains(&v.as_str()) && !v.ends_with('s'))))
    })
}

/// A duty on whoever reads it: "every family must choose", "cars have to be out by", "we require".
fn duty(low: &str) -> bool {
    const DO: &[&str] = &[
        "choose", "pay", "return", "exchange", "confirm", "register", "sign", "send", "submit", "complete", "reply", "respond", "answer", "renew", "collect", "book", "bring", "provide", "tell", "reach", "hand", "fill", "give", "move", "pick",
    ];
    const BE: &[&str] = &["out", "with", "paid", "returned", "collected", "signed", "chosen", "confirmed", "picked", "removed", "moved", "submitted", "completed", "sent", "exchanged", "renewed", "in"];
    let words: Vec<&str> = low.split(|c: char| !c.is_alphanumeric() && c != '\'').filter(|w| !w.is_empty()).collect();
    let must = words.iter().enumerate().any(|(i, w)| {
        let from = match *w {
            "must" => i + 1,
            "have" | "has" | "need" | "needs" if words.get(i + 1) == Some(&"to") => i + 2,
            "please" => i + 1,
            _ => return false,
        };
        // "We will have to cut our plans" is their duty.
        !(i > 0 && matches!(words[i - 1], "i" | "we" | "will" | "don't" | "not" | "they")) && words.get(from).is_some_and(|v| DO.contains(v) || (*v == "be" && words.get(from + 1).is_some_and(|b| BE.contains(b))))
    });
    must || any(low, &["we require", "i require", "shall require", "will require", "we need a yes", "we need your", "we are missing", "we're missing", "still missing", "we lack", "i lack", "don't have a", "do not have a", "haven't got your", "deadline to answer", "deadline to reply", "deadline to respond", "deadline to file", "deadline to appeal"])
}

/// What a tool passes on from somebody to the reader: whether they are named, and the sentence
/// that asks them something.
struct Passed<'a> {
    ask: Option<Sentence<'a>>,
}

/// A comment, a mention or a message that a tool passes on. The tool's words are the same whoever
/// is meant, so the comment itself is read: whom it names, and whether it asks.
fn passed_on<'a>(m: &Message<'a>) -> Option<Passed<'a>> {
    const TO_YOU: &[&str] = &[
        "mentioned you", "tagged you", "you were mentioned", "replied to you", "replied to your", "responded to your", "commented on your", "assigned you", "assigned a comment to you", "sent you a message", "sent you a new message", "new message from", "asked you", "messaged you",
        "te ha mencionado", "te mencionó", "hat dich", "hat sie in", "vous a mentionné", "t'a mentionné", "mencionou você", "ti ha menzionato", "heeft je genoemd",
    ];
    const COMMENT: &[&str] = &["commented", "new comment", "new comments", "left a comment", "added a comment", "comment from", "new reply", "wrote a comment", "hat kommentiert", "a commenté", "comentó", "comentou"];
    if m.human || m.whole.is_empty() {
        return None;
    }
    let mut end = m.whole.len().min(READ_MAX);
    while !m.whole.is_char_boundary(end) {
        end -= 1;
    }
    let body = &m.whole[..end];
    let subject = m.subject.to_lowercase();
    let top = body.lines().filter(|l| !l.trim().is_empty()).take(6).map(|l| l.to_lowercase()).collect::<Vec<_>>();
    let says = |words: &[&str]| any(&subject, words) || top.iter().any(|l| any(l, words));
    let to_you = says(TO_YOU);
    if !to_you && !says(COMMENT) {
        return None;
    }
    // The tool says it is about the reader. Where no handle is theirs as the account has it, the one it
    // names is: "@jordy" for an account called "jellis".
    const NAMES_YOU: &[&str] = &["mentioned you", "tagged you", "you were mentioned", "te ha mencionado", "te mencionó", "hat dich", "hat sie in", "vous a mentionné", "t'a mentionné", "mencionou você", "ti ha menzionato", "heeft je genoemd"];
    let handle = |w: &str| w.trim_start_matches(['"', '\'', '(', '\u{201c}', '\u{2018}']).strip_prefix('@').filter(|h| h.len() > 1).map(str::to_owned);
    let known_there = body.split_whitespace().filter_map(handle).any(|h| is_me(&h, m.first_name));
    let any_is_me = says(NAMES_YOU) && !known_there;
    let mut named = to_you;
    let mut ask = None;
    for line in body.lines() {
        let line = line.trim_start_matches(['>', ' ', '\t', '"', '\'', '\u{201c}', '\u{2018}']).trim();
        let low = line.to_lowercase();
        if any(&low, &["unsubscribe", "notification settings", "you're getting this", "you are receiving", "you're receiving", "you received this"]) {
            break;
        }
        if low.starts_with("you: ") {
            continue;
        }
        let words = || line.split_whitespace().map(|w| w.trim_start_matches(['"', '\'', '(', '\u{201c}', '\u{2018}']));
        let handles = words().filter(|w| w.starts_with('@') && w.len() > 2).count();
        let me = handles <= 3 && words().any(|w| w.strip_prefix('@').is_some_and(|h| is_me(h, m.first_name) || any_is_me && handles == 1));
        // Three or more names in one line is a raffle, and a comment that names only others is theirs.
        if handles > 0 && !me {
            if handles >= 3 {
                return None;
            }
            continue;
        }
        named |= me;
        if !(me || to_you) || any(&low, TO_YOU) && !me && handles == 0 && !low.contains('?') {
            continue;
        }
        if ask.is_none() {
            // "Marcus Bell: Should I take it out of your half?"
            ask = sentences(line).into_iter().find(|s| {
                let said = s.low.split_once(": ").map_or(s.low.as_str(), |(_, said)| said);
                let to_me = said.trim_start_matches(|c: char| !c.is_alphanumeric() && c != '@');
                let to_me = if to_me.starts_with('@') { to_me.split_once(' ').map_or("", |(_, r)| r) } else { to_me };
                is_question(s.raw, to_me) || any(&s.low, REQUEST) || any(&s.low, WAITING) || asks_review(&s.low) || asks_by_shape(&s.low) || loses(&s.low)
            });
        }
    }
    named.then_some(Passed { ask })
}

/// "@jordan", "@Jordan.Ellis", "@jordan_e" and "@you".
fn is_me(handle: &str, first_name: &str) -> bool {
    let first = handle.split(|c: char| !c.is_alphanumeric()).next().unwrap_or("");
    first.eq_ignore_ascii_case("you") || (!first_name.is_empty() && same_name(first, first_name))
}

/// A forward with a few words that hand it to the reader: "Yours, I think?", "Over to you". What is
/// asked then stands in the part below, written to somebody else.
fn handed_over<'a>(m: &Message<'a>) -> Option<Sentence<'a>> {
    if !m.human || !m.known || m.addressed == Addressed::Copied || m.whole.is_empty() {
        return None;
    }
    let mut at = 0;
    let line = m.whole.split_inclusive('\n').find(|l| {
        let low = l.trim().to_lowercase();
        let marks = ["---------- forwarded message", "begin forwarded message", "-----original message"].iter().any(|q| low.starts_with(q));
        at += if marks { 0 } else { l.len() };
        marks
    })?;
    let own = m.whole[..at].to_lowercase();
    if own.split_whitespace().count() > 40 || !puts_it_to_you(&own) || any(&own, SETTLED) || any(&own, &["fyi", "already", "i've", "i'll", "i have", "i will"]) {
        return None;
    }
    let mut end = m.whole.len().min(READ_MAX);
    while !m.whole.is_char_boundary(end) {
        end -= 1;
    }
    let below = m.whole.get(at + line.len()..end)?;
    let header = |l: &str| ["from:", "to:", "cc:", "sent:", "date:", "subject:", "von:", "an:", "betreff:", "de:", "objet:"].iter().any(|h| l.trim().to_lowercase().starts_with(h));
    sentences(below).into_iter().filter(|s| !header(s.raw)).find(|s| is_question(s.raw, &s.low) && !s.low.contains("believe") || any(&s.low, REQUEST) || asks_by_shape(&s.low) || duty(&s.low) || any(&s.low, &["could someone", "could somebody", "can someone", "can somebody", "has to be"]))
}

/// The text up to its footer, or to the earlier message it quotes.
fn before_footer(text: &str) -> &str {
    let mut at = 0;
    let mut last = "";
    for line in text.split_inclusive('\n') {
        let low = line.trim().to_lowercase();
        // What follows was written earlier, or by somebody else. "On … wrote:" may be wrapped.
        let opens = |l: &str| ["on ", "am ", "le ", "el ", "em ", "il ", "op "].iter().any(|p| l.starts_with(p));
        let closes = ["wrote:", "schrieb:", "a écrit :", "a écrit:", "escribió:", "escreveu:", "ha scritto:", "schreef:"].iter().any(|e| low.ends_with(e));
        if closes && opens(&low) {
            return &text[..at];
        }
        if closes && opens(&last.trim().to_lowercase()) {
            return &text[..at - last.len()];
        }
        if ["-----original message", "---------- forwarded message", "begin forwarded message"].iter().any(|q| low.starts_with(q)) || (["sent:", "date:", "gesendet:", "datum:", "envoyé:", "enviado:"].iter().any(|h| low.starts_with(h)) && ["from:", "von:", "de:"].iter().any(|h| last.trim().to_lowercase().starts_with(h))) {
            return &text[..at];
        }
        // A real sentence near the top may say "privacy policy" too: footers come late.
        // A footer's own line is short or a string of links, and asks nothing: "why is the unsubscribe
        // button broken?" is not one.
        let bar = low.contains(" | ") || low.contains(" · ") || low.split_whitespace().count() <= 5;
        let certain = at > 0 && bar && any(&low, &["unsubscribe", "manage preferences", "email preferences", "all rights reserved"]);
        if !low.contains('?') && (certain || (at * 5 >= text.len() * 2 && any(&low, FOOTER))) {
            return &text[..at];
        }
        last = line;
        at += line.len();
    }
    text
}

/// A full stop that ends no sentence: "Dr. Ellis", "No. 12", "5. Januar".
fn abbreviates(before: &str, after: &str) -> bool {
    let word = before.rsplit(|c: char| c.is_whitespace()).next().unwrap_or("");
    let ordinal = !word.is_empty() && word.len() <= 2 && word.bytes().all(|b| b.is_ascii_digit()) && after.trim_start_matches(' ').chars().next().is_some_and(char::is_alphabetic) && !after.starts_with('\n');
    let goes_on = !matches!(word.to_lowercase().as_str(), "a.m" | "p.m") || after.trim_start().starts_with(char::is_lowercase);
    ordinal || goes_on && matches!(word.to_lowercase().as_str(), "dr" | "jan" | "feb" | "mar" | "apr" | "aug" | "sep" | "sept" | "oct" | "nov" | "dec" | "a.m" | "p.m" | "e.g" | "i.e" | "mr" | "mrs" | "ms" | "prof" | "st" | "no" | "nr" | "vs" | "approx" | "herr" | "sr" | "sra")
}

fn sentences(text: &str) -> Vec<Sentence<'_>> {
    let one = |raw: &'_ str| -> Option<(String, bool)> {
        if raw.chars().filter(|c| c.is_alphanumeric()).count() < 3 {
            return None;
        }
        let low = raw.to_lowercase().replace('\u{2019}', "'");
        let conditional = !(any(&low, POLITE) && !any(&low, &["if you can't", "if you cannot", "if you could not", "if that works badly"])) && CONDITIONAL.iter().any(|c| if c.ends_with(' ') { low.starts_with(c) || low.match_indices(c).any(|(i, _)| low[..i].ends_with(", ")) } else { low.contains(c) });
        Some((low, conditional))
    };
    let mut out = Vec::new();
    let mut start = 0;
    let last = std::iter::once((text.len(), '\0'));
    for (i, c) in text.char_indices().chain(last) {
        let end = (i + c.len_utf8()).min(text.len());
        let ends = match c {
            '\n' | '\0' | '。' | '！' | '？' => true,
            '.' => text[end..].chars().next().is_none_or(char::is_whitespace) && !abbreviates(&text[start..i], &text[end..]),
            '!' | '?' => text[end..].chars().next().is_none_or(|n| !n.is_alphanumeric()),
            _ => false,
        };
        if ends {
            let raw = text[start..end].trim();
            if !raw.starts_with('>')
                && let Some((low, conditional)) = one(raw)
            {
                out.push(Sentence { raw, low, conditional });
            }
            start = end;
        }
    }
    out
}

/// A limit in time: "before December 28", "no later than Friday", "by 5pm today". A word that sets
/// a limit, with a day, a month or a clock time close after it.
fn has_limit(low: &str) -> bool {
    const DAYS: &[&str] = &[
        "christmas", "easter", "weihnachten", "ostern", "noël", "navidad", "natale", "natal", "kerst",
        "today", "tonight", "tomorrow", "noon", "midnight", "eod", "monday", "tuesday", "wednesday", "thursday", "friday", "saturday", "sunday", "mon", "tue", "tues", "wed", "thu", "thurs", "fri", "sat", "sun", "hoy", "mañana", "lunes",
        "martes", "miércoles", "jueves", "viernes", "heute", "morgen", "montag", "dienstag", "mittwoch", "donnerstag", "freitag", "demain", "lundi", "mardi", "mercredi", "jeudi", "vendredi", "hoje", "amanhã", "segunda", "sexta",
        "samstag", "sonntag", "samedi", "dimanche", "sábado", "domingo", "sabato", "domenica", "domani", "lunedì", "martedì", "mercoledì", "giovedì", "venerdì", "maandag", "dinsdag", "woensdag", "donderdag", "vrijdag",
    ];
    const MONTHS: &[&str] = &[
        "jan", "january", "feb", "february", "mar", "march", "may", "apr", "april", "june", "jun", "july", "jul", "aug", "august", "sep", "sept", "september", "oct", "october", "nov", "november", "dec", "december", "enero", "febrero", "marzo", "abril", "mayo",
        "junio", "julio", "agosto", "septiembre", "octubre", "noviembre", "diciembre", "januar", "februar", "märz", "mai", "juni", "juli", "oktober", "dezember", "janvier", "février", "mars", "avril", "juin", "juillet", "août", "septembre",
        "octobre", "novembre", "décembre", "janeiro", "fevereiro", "março", "maio", "junho", "julho", "setembro", "outubro", "novembro", "dezembro", "gennaio", "febbraio", "aprile", "maggio", "giugno", "luglio", "settembre", "ottobre",
        "dicembre", "januari", "februari", "maart", "mei", "augustus",
    ];
    // "Within 3 days", "in the next 48 hours".
    // "The request ends tomorrow at noon."
    if any(low, &["ends", "closes", "expires", "runs out"]) && any(low, &["today", "tonight", "tomorrow"]) {
        return true;
    }
    let spans = |low: &str| {
        let words: Vec<&str> = low.split_whitespace().filter(|w| !matches!(*w, "von" | "the" | "next")).map(|w| match w { "one" => "1", "two" => "2", "three" => "3", "five" => "5", "seven" => "7", "ten" => "10", w => w }).collect();
        words.windows(3).any(|w| {
            matches!(w[0], "within" | "next" | "próximos" | "nächsten" | "prochains" | "prossimi" | "binnen" | "innerhalb" | "sous") && w[1].parse::<u32>().is_ok_and(|n| n <= if ["hour", "hora", "stund", "heur", "ore", "uur"].iter().any(|u| w[2].starts_with(u)) { 72 } else { 14 })
                && ["day", "hour", "week", "business", "día", "dia", "hora", "tag", "stunde", "jour", "heure", "giorni", "ore", "dagen", "uur", "working"].iter().any(|u| w[2].starts_with(u))
        })
    };
    if spans(low) {
        return true;
    }
    // "The deadline to answer is 15 January."
    if let Some((_, after)) = low.split_once("deadline") && let Some((_, date)) = after.split_once(" is ") {
        let first = date.split_whitespace().take(3).map(|w| w.trim_matches(|c: char| !c.is_alphanumeric())).collect::<Vec<_>>();
        if first.iter().any(|w| MONTHS.contains(w) || (DAYS.contains(w) && *w != "sat" && *w != "sun")) {
            return true;
        }
    }
    if low.contains("までに") || low.contains("期限") || low.contains("之前") || low.contains("까지") {
        return low.chars().any(|c| c.is_ascii_digit());
    }
    let words: Vec<&str> = low.split(|c: char| c.is_whitespace() || matches!(c, ',' | '(' | ')')).filter(|w| !w.is_empty()).collect();
    let bare = |w: &str| w.trim_end_matches("'s").trim_matches(|c: char| !c.is_alphanumeric()).to_owned();
    // 12/31, 31.12.2026 or 2026-12-31.
    let dated = |w: &str| {
        let parts: Vec<&str> = w.split(['/', '.', '-']).filter(|p| !p.is_empty()).collect();
        (2..=3).contains(&parts.len()) && parts.iter().all(|p| p.len() <= 4 && p.bytes().all(|b| b.is_ascii_digit())) && parts.iter().filter(|p| p.len() <= 2 && p.parse::<u8>().is_ok_and(|n| (1..=31).contains(&n))).count() >= 2 && (parts.len() == 3 || w.contains('/'))
    };
    let time = |w: &str| w.split_once(':').is_some_and(|(h, m)| h.parse::<u8>().is_ok_and(|h| h < 24) && m.get(..2).is_some_and(|m| m.parse::<u8>().is_ok_and(|m| m < 60)));
    words.iter().enumerate().any(|(i, w)| {
        let sets = matches!(*w, "by" | "before" | "until" | "antes" | "hasta" | "bis" | "avant" | "até" | "entro" | "vóór" | "voor" | "uiterlijk") || (*w == "than" && i > 0 && words[i - 1] == "later");
        sets && (i + 1..words.len().min(i + 6)).any(|k| {
            let n = bare(words[k]);
            let near_number = |d: usize| words.get(d).is_some_and(|x| bare(x).chars().next().is_some_and(|c| c.is_ascii_digit()));
            let clock = n.chars().next().is_some_and(|c| c.is_ascii_digit()) && (time(&n) || n.trim_start_matches(|c: char| c.is_ascii_digit()) == "am" || n.trim_start_matches(|c: char| c.is_ascii_digit()) == "pm" || words.get(k + 1).is_some_and(|x| matches!(bare(x).as_str(), "am" | "pm" | "a.m" | "p.m" | "uhr")));
            // "Before I sat down", "avant mon départ": a day's short form counts only after an English cue.
            // "By the 6th", "before the evening of the 15th".
            let ordinal = ["st", "nd", "rd", "th"].iter().any(|e| n.strip_suffix(e).is_some_and(|d| !d.is_empty() && d.len() <= 2 && d.bytes().all(|b| b.is_ascii_digit())));
            let day = ordinal || DAYS.contains(&n.as_str()) && !(matches!(n.as_str(), "mon" | "sat" | "sun" | "wed") && (!matches!(*w, "by" | "before" | "until" | "than") || (k > i + 1 && matches!(words[k - 1], "i" | "the" | "we" | "they" | "he" | "she" | "you"))));
            day || dated(&n) || clock || (MONTHS.contains(&n.as_str()) && (near_number(k + 1) || near_number(k - 1) || (matches!(words[k - 1], "de" | "of") && near_number(k - 2))))
        }) || (sets && {
            let at = i + 1 + usize::from(words.get(i + 1) == Some(&"the"));
            words.get(at).is_some_and(|x| matches!(*x, "end" | "close")) && words.get(at + 1) == Some(&"of") && words.get(at + 2 + usize::from(words.get(at + 2).is_some_and(|x| matches!(*x, "the" | "this")))).is_some_and(|x| matches!(bare(x).as_str(), "day" | "business" | "week" | "month" | "today")) })
    })
}

/// Whether the reader is called on by name: "Jordan, any chance you could …", "@jordan can you".
fn calls_on(raw: &str, first_name: &str) -> bool {
    !first_name.is_empty()
        && raw.split_whitespace().enumerate().any(|(i, w)| {
            let name = w.trim_matches(|c: char| !c.is_alphanumeric());
            // "Copying Jordan, can we …" speaks of them, not to them.
            let greeting = i == 1 && raw.split_whitespace().next().is_some_and(|h| matches!(h.trim_matches(|c: char| !c.is_alphanumeric()).to_lowercase().as_str(), "hi" | "hey" | "hello" | "and" | "so" | "ok" | "thanks"));
            same_name(name, first_name) && (w.starts_with('@') || i == 0 || (greeting && w.ends_with(',')))
        })
}

/// "Would you believe that …": a way to tell something.
fn tells(low: &str) -> bool {
    ["can you ", "could you ", "would you ", "do you ", "can ", "you won't "].iter().any(|a| ["believe", "imagine", "guess"].iter().any(|v| low.contains(&format!("{a}{v}"))))
}

/// "We wondered whether one of you would speak": a question told as a thought.
fn wonders(low: &str) -> bool {
    any(low, &["wonder", "wondered", "wondering"]) && any(low, &["if", "whether"]) && any(low, &["you", "you'd", "your"])
}

/// "Let us know who picks up your child": an answer is wanted, whatever the word after "know". Not
/// "let us know if you have any questions".
fn wants_word(low: &str) -> bool {
    ["let me know ", "let us know ", "tell me ", "tell us "].iter().any(|p| {
        low.match_indices(p).any(|(i, _)| {
            let rest = &low[i + p.len()..];
            rest.split_whitespace().take(5).map(|w| w.trim_matches(|c: char| !c.is_alphanumeric())).any(|w| matches!(w, "who" | "what" | "when" | "where" | "which" | "whether" | "how")) && !any(rest, &["how it", "how that", "how they", "any questions", "questions", "anything", "any problems", "any issues", "you think", "you need", "you have", "you want", "you'd like", "you are ever", "you're ever", "we can help"])
        })
    })
}

/// A question as people type one, with or without its question mark. Not "can you believe it?!".
fn is_question(raw: &str, low: &str) -> bool {
    let end = raw.trim_end_matches(|c: char| !c.is_alphanumeric() && !matches!(c, '?' | '？' | '!'));
    // "Would you believe that …?" is told, not asked. "Who's a good boy?" and "why do people do this?"
    // are asked of the air: they leave out both the writer and the reader.
    let told = tells(low);
    let of_the_air = ["who ", "who's ", "why "].iter().any(|w| low.trim_start_matches(|c: char| !c.is_alphabetic()).starts_with(w)) && !any(low, &["you", "your", "we", "us", "i", "me", "my", "our"]);
    if told || of_the_air || low.ends_with(", right?") || end.ends_with("?!") || end.ends_with("!?") || any(low, &["can you believe", "who knew", "how is it already", "isn't it"]) {
        return false;
    }
    if end.ends_with(['?', '？']) {
        return true;
    }
    // Without its mark a question is told by how it opens: "there's any chance of rain" isn't one.
    if raw.trim_end().ends_with('!') {
        return false;
    }
    let mut open = low;
    // "hey jordan do you still have …": what follows a greeting may be a name.
    let hello = open.split_whitespace().next().is_some_and(|w| matches!(w, "hey" | "hi" | "hello"));
    if hello && let Some(named) = open.splitn(3, ' ').nth(2) && ASKING.iter().any(|a| named.starts_with(a) && !named[a.len()..].starts_with(char::is_alphanumeric)) {
        return true;
    }
    while let Some((first, rest)) = open.split_once([' ', ',']) {
        if !matches!(first, "hey" | "hi" | "hello" | "anyway" | "so" | "ok" | "okay" | "also" | "and" | "but" | "btw" | "quick" | "q" | "sorry" | "to" | "bother" | "you" | "yo" | "oh" | "" | "-") {
            break;
        }
        open = rest.trim_start();
    }
    ASKING.iter().any(|a| open.starts_with(a) && !open[a.len()..].starts_with(char::is_alphanumeric)) || any(low, ASKING_ANYWHERE)
}

/// Whether a message waits for an answer: it holds a question, or asks for something ("please send me
/// the signed copy"). What it quotes and its footer don't count, nor "if you have any questions".
pub(crate) fn wants_answer(text: &str) -> bool {
    let mut end = text.len().min(READ_MAX);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    let requested = |low: &str| any(low, REQUEST) && !tells(low);
    sentences(before_footer(&text[..end])).iter().filter(|s| !s.conditional).any(|s| is_question(s.raw, &s.low) || requested(&s.low) || wants_word(&s.low) || asks_by_shape(&s.low))
}

/// Whether a question is put to the reader, going by the word for "you".
fn puts_it_to_you(low: &str) -> bool {
    any(low, &["you", "your", "yours", "you're", "you've", "you'd"])
        || low.contains('¿')
        || low.contains('？')
        || low.split(|c: char| !c.is_alphabetic()).any(|w| matches!(w, "du" | "dir" | "dich" | "dein" | "deine" | "sie" | "ihnen" | "ihr" | "ihre" | "tu" | "te" | "toi" | "vous" | "votre" | "você" | "teu" | "sua" | "ti" | "tuo" | "lei" | "je" | "jij" | "jouw"))
}

/// An instruction by its shape: "please" with a verb that asks for work, or a duty put on the
/// reader. "Please note" and "please visit" ask for nothing. Counted only next to a date or a
/// consequence: by itself it is how companies talk.
fn asks_by_shape(low: &str) -> bool {
    const WORK: &[&str] = &[
        "submit", "upload", "verify", "update", "confirm", "complete", "approve", "sign", "pay", "remit", "renew", "enroll", "enrol", "send", "reply", "respond", "rsvp", "schedule", "reschedule", "select", "choose", "provide", "fill", "review",
        "authorize", "activate", "deposit", "finish", "enter", "register", "settle", "generate", "drop", "pick", "attach", "answer", "accept", "add", "set",
    ];
    // "Please log in to pay" is an instruction to pay.
    let opened = any(low, &["please log in", "please sign in", "please login", "please open"]) && any(low, &["pay", "finish", "complete", "confirm", "update", "submit", "verify", "submit payment", "bill", "bestätigen"]);
    let duty = !any(low, &["you need to know", "all you need to do", "everything you need"]) && any(low, &["you need to", "you'll need to", "you will need to", "you must", "we need you to", "i just need", "i'll need", "has not been submitted", "you haven't", "waiting for a required", "to complete your"]);
    let verb = low.match_indices("please ").any(|(i, _)| low[i + 7..].split(|c: char| !c.is_alphabetic() && c != '\'').find(|w| !w.is_empty() && !matches!(*w, "kindly" | "also" | "just" | "now")).is_some_and(|v| WORK.contains(&v)));
    let elsewhere = any(low, &["bitte melden", "bitte aktualisieren", "actualice", "realice", "atualize", "preencha", "effettui", "aggiorni", "betaal", "veuillez confirmer", "veuillez mettre", "veuillez régler", "veuillez signer", "veuillez envoyer", "veuillez compléter", "合わせて"]);
    opened || duty || verb || elsewhere
}

/// Whether a name is that of somebody else it was sent to, by their name or their address.
fn is_one_of(name: &str, others: &[(&str, &str)]) -> bool {
    let name = name.to_lowercase();
    others.iter().any(|(shown, address)| {
        let local = address.split('@').next().unwrap_or("").to_lowercase();
        let parts = |s: &str| s.split(|c: char| !c.is_alphanumeric()).any(|p| !p.is_empty() && same_name(p, &name));
        parts(shown) || parts(&local) || (name.chars().count() >= 3 && local.starts_with(&name))
    })
}

/// Whom a sentence is put to by name: "Mina, can you", "Owen are you still".
fn put_to(raw: &str) -> Option<&str> {
    const NOT_NAMES: &[&str] = &[
        "hey", "hello", "sorry", "thanks", "okay", "yes", "yeah", "sure", "great", "also", "well", "please", "team", "guys", "folks", "all", "everyone", "anyone", "morning", "afternoon", "quick", "question", "reminder", "update",
        "what", "when", "where", "which", "who", "why", "how", "you", "they", "there", "these", "those", "and", "but", "then", "now", "today", "tomorrow", "friends", "neighbors", "neighbours", "otherwise", "finally", "lastly", "hola", "hallo", "bonjour", "ciao", "sir", "madam",
    ];
    let words: Vec<&str> = raw.split_whitespace().take(3).collect();
    let [first, second, third] = words[..] else { return None };
    let name = first.trim_end_matches(',');
    let is_name = name.chars().count() >= 3 && name.chars().next().is_some_and(char::is_uppercase) && name.chars().skip(1).all(char::is_lowercase);
    let second = second.to_lowercase();
    let verb = matches!(second.as_str(), "can" | "could" | "would" | "will" | "are" | "do" | "did" | "have");
    // "Mina, please …" and "Mina, can you …", or without the comma only with "you": "Payouts are
    // paused" names nobody.
    let asks = if first.ends_with(',') { verb || second == "please" } else { verb && third.eq_ignore_ascii_case("you") };
    (is_name && asks && !NOT_NAMES.contains(&name.to_lowercase().as_str())).then_some(name)
}

/// The same name, or a short form of it: Jon and Jonathan.
fn same_name(a: &str, b: &str) -> bool {
    const SHORT: &[(&str, &str)] = &[
        ("mike", "michael"), ("bill", "william"), ("will", "william"), ("bob", "robert"), ("rob", "robert"), ("dan", "daniel"), ("dave", "david"), ("liz", "elizabeth"), ("beth", "elizabeth"), ("kate", "katherine"), ("kate", "catherine"),
        ("tom", "thomas"), ("jim", "james"), ("jon", "jonathan"), ("matt", "matthew"), ("nick", "nicholas"), ("chris", "christopher"), ("chris", "christine"), ("alex", "alexander"), ("alex", "alexandra"), ("sam", "samuel"),
        ("sam", "samantha"), ("ben", "benjamin"), ("joe", "joseph"), ("jo", "joanna"), ("ed", "edward"), ("steve", "steven"), ("tony", "anthony"), ("andy", "andrew"), ("greg", "gregory"), ("jen", "jennifer"), ("meg", "megan"),
        ("maggie", "margaret"), ("rick", "richard"), ("dick", "richard"), ("ron", "ronald"), ("ken", "kenneth"), ("josh", "joshua"), ("zach", "zachary"), ("tim", "timothy"), ("pat", "patricia"), ("pat", "patrick"), ("jordy", "jordan"),
    ];
    let (a, b) = (a.to_lowercase(), b.to_lowercase());
    a == b || SHORT.iter().any(|(s, l)| (a == *s && b == *l) || (b == *s && a == *l))
}

/// Greetings that name a role, so may well mean the reader.
const ANYONE: &[&str] = &[
    "there", "all", "everyone", "team", "customer", "member", "members", "patient", "cardmember", "cardholder", "client", "resident", "residents", "tenant", "homeowner", "neighbor", "neighbour", "guys", "folks", "friend", "friends",
    "student", "students", "parent", "parents", "sir", "madam", "colleague", "colleagues", "subscriber", "user", "guest", "valued", "account", "monsieur", "madame", "señor", "señora", "herr", "frau", "kunde", "client,",
];

/// Whom the greeting names, when it names somebody: "Hi Nora," is Nora.
fn greeted(text: &str) -> Option<String> {
    let line = text.lines().find(|l| !l.trim().is_empty())?.trim();
    let mut words = line.split_whitespace();
    let hello = words.next()?.trim_matches(|c: char| !c.is_alphanumeric()).to_lowercase();
    if !matches!(hello.as_str(), "hi" | "hello" | "hey" | "dear" | "hola" | "hallo" | "bonjour" | "salut" | "olá" | "oi" | "ciao") {
        return None;
    }
    let raw = words.next()?;
    let name = raw.trim_matches(|c: char| !c.is_alphanumeric());
    // "Hi Nora," or "Hi Nora" alone: "Hey just checking in" names nobody.
    let named = name.chars().next().is_some_and(char::is_uppercase) && (raw.ends_with([',', '!', ':', '-', '\u{2014}']) || words.next().is_none());
    named.then(|| name.to_lowercase())
}

/// Whether a bill is paid by itself: direct debit, autopay, a card that will be charged.
pub fn collects_itself(text: &str) -> bool {
    let mut end = text.len().min(READ_MAX);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    sentences(before_footer(&text[..end])).iter().any(|s| any(&s.low, AUTOMATIC) && !any(&s.low, NOT_AUTOMATIC))
}

/// Read one message.
pub fn read(m: &Message<'_>) -> Reading {
    let mut end = m.text.len().min(READ_MAX);
    while !m.text.is_char_boundary(end) {
        end -= 1;
    }
    let body = before_footer(&m.text[..end]);
    let mut line = m.subject.len().min(1000);
    while !m.subject.is_char_boundary(line) {
        line -= 1;
    }
    let mut all = sentences(&m.subject[..line]);
    let in_subject = all.len();
    all.extend(sentences(body));
    let theirs = |name: &str| !same_name(name, m.first_name) && is_one_of(name, m.others);
    // A name nobody else here has, in a mail sent to the reader too, is what somebody calls the reader.
    let mine = |name: &str| same_name(name, m.first_name) || (matches!(m.addressed, Addressed::Directly | Addressed::Among) && !is_one_of(name, m.others));
    let elsewhere = |s: &Sentence<'_>| put_to(s.raw).is_some_and(theirs);
    let plain: Vec<(usize, &Sentence<'_>)> = all.iter().enumerate().filter(|(_, s)| !s.conditional && !elsewhere(s)).collect();
    let find = |words: &[&str]| plain.iter().filter(|(_, s)| any(&s.low, words)).max_by_key(|(i, _)| *i >= in_subject).map(|(_, s)| *s);

    let mut reasons: Vec<Reason> = Vec::new();
    let mut add = |code: &'static str, points: i32, phrase: &'static str| reasons.push(Reason { code, points, phrase });

    let passed = passed_on(m);
    let handed = handed_over(m);
    let limited = m.due_ms.is_some_and(|d| d + 86_400_000 > m.sent_ms) || all.iter().any(|s| has_limit(&s.low) && (!s.conditional || any(&s.low, &["you have to", "you must", "please"]) || any(&s.low, SILENCE) || bare_order(s.raw)));
    let at_stake = all.iter().any(|s| any(&s.low, COST) || (!m.invite && loses(&s.low)));
    // The limit or the consequence belongs to the instruction: the same sentence, or the next one.
    // "Please arrive early" in a mail that also names a fee is only advice.
    let presses = |i: usize| all.get(i).is_some_and(|s| any(&s.low, &["today", "tonight"]) || has_limit(&s.low) || any(&s.low, COST) || loses(&s.low));
    // "Choose another train": an order, but so is "Choose your gift". It takes a loss to be one here.
    let order = |low: &str| at_stake && low.split(|c: char| !c.is_alphabetic()).next().is_some_and(|v| matches!(v, "choose" | "confirm" | "send" | "add" | "check" | "renew" | "exchange" | "pay" | "return" | "reply" | "tell" | "answer" | "upload" | "complete" | "submit" | "pick" | "accept" | "enter" | "generate" | "revoke"));
    let short = body.split_whitespace().take(91).count() <= 90;
    // "If you are not at home, leave a key by the 6th. Flats he cannot enter will be charged." The "if"
    // is about them, and what follows is still an order with a day and a loss.
    let either_way = all.iter().enumerate().find(|(i, s)| {
        let does = s.low.split_once(',').is_some_and(|(_, then)| bare_order(then) || any(then, &["you have to", "you must", "please"]));
        s.conditional && does && has_limit(&s.low) && (loses(&s.low) || all.get(*i + 1).is_some_and(|n| loses(&n.low) || any(&n.low, COST)))
    }).map(|(_, s)| s);
    let shaped = plain.iter().filter(|(i, s)| (limited || at_stake) && (asks_by_shape(&s.low) || duty(&s.low) || order(&s.low) || lacks(&s.low) || (!m.bulk && !any(&s.low, &["if you", "if your", "if anything"]) && bare_order(s.raw))) && ((*i > 0 && presses(*i - 1) && bare_order(s.raw)) || (short && !m.bulk && limited && at_stake && lacks(&s.low)) || presses(*i) || presses(*i + 1) || (*i < in_subject && limited && at_stake && !m.bulk))).max_by_key(|(i, _)| *i >= in_subject).map(|(_, s)| *s);
    // Silence that will be taken for an answer asks for one. Sellers say it too, so from a stranger it
    // takes a day by which.
    let silence = all.iter().find(|s| any(&s.low, SILENCE) && (m.known || (limited && (!m.bulk || s.low.contains("until you")))));
    // Somebody they know who can't go on without them, or asks with an "if" in front.
    let waiting = if m.human && m.known { all.iter().skip(in_subject).find(|s| !elsewhere(s) && ((any(&s.low, WAITING) && !any(&s.low, &["anything", "any questions", "questions"])) || (any(&s.low, &["i can't", "i cannot", "we can't", "we cannot"]) && any(&s.low, &["without"])) || (s.conditional && any(&s.low, REQUEST)) || (loses(&s.low) && any(&s.low, &["you", "your"])) || (s.low.contains("unless you") && !any(&s.low, &["say otherwise", "want", "like", "prefer"])))) } else { None };
    let request = plain.iter().filter(|(_, s)| (any(&s.low, REQUEST) || wants_word(&s.low) || (m.human && wonders(&s.low)) || (m.human && !m.bulk && lacks(&s.low) && any(&s.low, &["i", "i'll", "we", "they", "they'll", "wir", "ich"]))) && !tells(&s.low)).max_by_key(|(i, _)| *i >= in_subject).map(|(_, s)| *s).or(silence).or(shaped).or(either_way).or(waiting).or(handed.as_ref());
    let review = plain.iter().filter(|(i, s)| asks_review(&s.low) || (!m.human && *i < in_subject && wants_decision(&s.low))).max_by_key(|(i, _)| *i >= in_subject).map(|(_, s)| *s);
    // Coffee can be overdue and a talk declined: money has to be meant.
    let money = |low: &str| any(low, MONEY) || low.contains(['$', '€', '£', '¥', '円']);
    let nothing_due = |low: &str| ["$0.00", "€0.00", "£0.00", "0,00 €", "0,00 eur"].iter().any(|z| low.match_indices(z).any(|(i, _)| !low[..i].ends_with(|c: char| c.is_ascii_digit() || matches!(c, '.' | ','))));
    // "Rent is 45 and is due by 31 December": not when the balance is nothing.
    let to_pay = |low: &str| any(low, &["must reach us", "due by"]) && !all.iter().any(|s| nothing_due(&s.low));
    let owed = plain.iter().filter(|(_, s)| (any(&s.low, OWED) || to_pay(&s.low)) && !nothing_due(&s.low) && (m.amount || money(&s.low))).max_by_key(|(i, _)| *i >= in_subject).map(|(_, s)| *s);
    // "Unexpected" alone is any late train: it has to be about something of the reader's to guard.
    let security = find(SECURITY).or_else(|| plain.iter().find(|(_, s)| any(&s.low, TAMPERED) && any(&s.low, GUARDED) && !s.low.starts_with("zero ") && !s.low.starts_with("no ")).map(|(_, s)| *s));
    // A domain, a policy or a permit that ends, and won't go on by itself.
    let runs_out = plain.iter().filter(|(i, s)| {
        any(&s.low, &["expires", "expire", "runs out", "ends on", "will lapse", "läuft ab", "läuft am", "expire le", "vence el", "scade il", "verloopt op"])
            && (any(&s.low, KEPT) || (*i < in_subject && s.low.split_whitespace().any(|w| w.contains('.') && w.len() > 5 && !w.ends_with('.'))))
    }).max_by_key(|(i, _)| *i >= in_subject).map(|(_, s)| *s).filter(|_| {
        let by_itself = all.iter().any(|s| any(&s.low, AUTOMATIC) && !any(&s.low, NOT_AUTOMATIC));
        !by_itself && (at_stake || all.iter().any(|s| any(&s.low, &["renewal is off", "not set to renew", "does not renew", "doesn't renew", "won't renew", "will not renew", "renewal failed", "renewal is turned off"])))
    });
    let hand_in = find(HAND_IN);
    let pick_time = find(PICK_TIME);
    let parcel = find(PARCEL);
    // Somebody the reader knows, writing to them alone, asks them, whatever words they use. In a long
    // letter a question may only be talk, so there it has to say "you".
    let everyone = plain.iter().any(|(_, s)| any(&s.low, &["can everyone", "could everyone", "can you all", "can you each", "everyone reply", "please reply with"]));
    let greeted_by_name = greeted(m.text).is_some_and(|n| !ANYONE.contains(&n.as_str()) && mine(&n)) && find(REQUEST).is_some();
    let called = everyone || greeted_by_name || plain.iter().any(|(_, s)| (calls_on(s.raw, m.first_name) || put_to(s.raw).is_some_and(mine)) && (is_question(s.raw, &s.low) || any(&s.low, REQUEST) || asks_by_shape(&s.low)));
    let question = plain.iter().find(|(i, s)| *i >= in_subject && is_question(s.raw, &s.low) && (puts_it_to_you(&s.low) || (m.known && short))).map(|(_, s)| *s);

    let (family, quote) = if let Some(p) = &passed && (p.ask.is_some() || review.is_none()) {
        add("named", 3, "Somebody wrote to you there");
        (Some(if p.ask.as_ref().is_some_and(|s| asks_review(&s.low)) { Family::Approval } else { Family::Personal }), p.ask.as_ref())
    } else if let Some(s) = review {
        add("review", 5, "Asks for your approval or signature");
        (Some(Family::Approval), Some(s))
    } else if let Some(s) = owed.filter(|s| !m.human || money(&s.low) || request.is_some()) {
        add("owed", 4, "Says you owe a payment");
        (Some(Family::Payment), Some(s))
    } else if let Some(s) = plain.iter().find(|(_, s)| any(&s.low, BILLED)).map(|(_, s)| *s).filter(|_| {
        // An invoice says what it comes to and by when, and never "please pay".
        m.amount && !m.human && m.due_ms.is_some_and(|d| d + 86_400_000 > m.sent_ms) && any(&m.subject.to_lowercase(), &["invoice", "bill", "statement", "rent", "tuition", "dues", "premium", "factura", "rechnung", "facture", "fattura", "fatura", "factuur"]) && !all.iter().any(|s| nothing_due(&s.low))
    }) {
        add("owed", 4, "Says you owe a payment");
        (Some(Family::Payment), Some(s))
    } else if let Some(s) = parcel.or_else(|| find(HELD).filter(|_| limited || at_stake)) {
        add("parcel", 5, "Needs a look");
        (Some(Family::Delivery), Some(s))
    } else if let Some(s) = runs_out.filter(|_| !m.human) {
        add("runs_out", 5, "Runs out unless you act");
        (Some(Family::Renewal), Some(s))
    } else if let Some(s) = security.filter(|_| !m.human) {
        add("security", 5, "Reports a problem with your account");
        (Some(Family::Security), Some(s))
    } else if m.invite {
        add("invite", 3, "An invitation waiting for your answer");
        (Some(Family::Scheduling), None)
    } else if let Some(s) = pick_time.filter(|_| request.is_some() || question.is_some()) {
        add("pick_time", 2, "Asks you to pick a time");
        (Some(Family::Scheduling), Some(s))
    } else if let Some(s) = hand_in.filter(|_| !m.human || request.is_some()) {
        add("hand_in", 3, "Asks you to send something in");
        (Some(Family::Submission), Some(s))
    } else if let Some(s) = request.or(question).filter(|_| m.human) {
        (Some(Family::Personal), Some(s))
    } else if let Some(s) = plain.iter().find(|(_, s)| m.threaded && calls_on(s.raw, m.first_name) && (is_question(s.raw, &s.low) || any(&s.low, REQUEST))).map(|(_, s)| *s) {
        add("mention", 2, "Mentions you");
        (Some(Family::Personal), Some(s))
    } else if let Some(s) = silence.or(shaped).or(either_way) {
        (Some(Family::Submission), Some(s))
    } else {
        (None, None)
    };

    let asked_there = passed.as_ref().is_some_and(|p| p.ask.is_some());
    // Code hosts copy the person they ask.
    let asked_by_tool = asked_there || m.threaded && (called || review.is_some_and(|s| any(&s.low, &["your review", "your approval", "your signature"])));
    if asked_there || (passed.is_none() && request.is_some()) {
        add("request", 3, "Asks you to do something");
    } else if question.is_some() && m.human {
        add("question", if (m.addressed == Addressed::Directly || called) && m.known { 3 } else { 1 }, "Asks you a question");
    }
    if m.human && !m.bulk {
        add("person", 2, "Written by a person");
    }
    if (m.addressed == Addressed::Directly || called) && !m.bulk || asked_by_tool {
        add("direct", 1, "Sent to you");
    }
    let open = plain.iter().any(|(_, s)| any(&s.low, OPEN));
    let cost = at_stake;
    let deadline = m.due_ms.is_some_and(|d| d + 86_400_000 > m.sent_ms) || (family.is_some() && plain.iter().any(|(_, s)| has_limit(&s.low)));
    if open {
        add("open", 1, "Not done yet");
    }
    if cost {
        add("cost", 2, "Something is held up or lost without you");
    }
    if deadline || either_way.is_some() {
        add("deadline", 2, "Has a deadline");
    }

    let called_by_name = plain.iter().any(|(_, s)| calls_on(s.raw, m.first_name) && (is_question(s.raw, &s.low) || any(&s.low, REQUEST)));
    if m.addressed == Addressed::Copied && !asked_by_tool && !called_by_name {
        add("copied", -5, "You are only copied");
    } else if m.addressed == Addressed::Among {
        if !called {
            add("among", -2, "Sent to a group");
        }
    }
    if greeted(m.text).is_some_and(|n| theirs(&n) && !ANYONE.contains(&n.as_str())) {
        add("greets_other", -5, "Addressed to someone else");
    }
    // "Suspended until this is resolved" isn't.
    if plain.iter().any(|(_, s)| (any(&s.low, SETTLED) || s.low.starts_with("nothing to ") || any(&s.low, &["nothing for you to", "nothing else needed", "nothing more needed"])) && (!any(&s.low, &["unless", "until"]) || any(&s.low, &["no need to reply"]))) {
        add("settled", -5, "Says it is settled");
    }
    if matches!(family, Some(Family::Payment)) && all.iter().any(|s| any(&s.low, AUTOMATIC) && !any(&s.low, NOT_AUTOMATIC)) {
        add("automatic", -4, "Paid automatically");
    }
    if !matches!(family, Some(Family::Payment)) && plain.iter().any(|(_, s)| any(&s.low, OFFER)) {
        add("offer", -4, "Reads like an offer");
    }
    // A bulk sender can still carry a personal obligation: a request with a date or a
    // consequence, not a request alone.
    if m.bulk && !m.threaded && !asked_there && !(family.is_some() && (cost || deadline || open)) {
        add("bulk", -2, "Sent in bulk");
    }
    if m.code {
        add("code", -8, "Carries a sign-in code");
    }
    if m.impostor_warns {
        add("impostor", -100, "May not be who it says it is");
    }

    let points = reasons.iter().map(|r| r.points).sum();
    reasons.sort_by_key(|r| std::cmp::Reverse(r.points.abs()));
    Reading { family, points, reasons, quote: quote.map(|s| asking_part(s.raw).chars().take(200).collect()), named: passed.is_some() }
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;

    impl<'a> Message<'a> {
        fn with(self, text: &'a str) -> Message<'a> {
            Message { text, ..self }
        }
    }

    fn person(subject: &'static str, text: &'static str) -> Message<'static> {
        Message { subject, text, first_name: "Jordan", addressed: Addressed::Directly, human: true, ..Message::default() }
    }

    /// A tool that passes on what somebody wrote in it.
    fn tool(subject: &'static str, whole: &'static str) -> Message<'static> {
        Message { subject, text: whole, whole, first_name: "Jordan", addressed: Addressed::Directly, ..Message::default() }
    }

    #[test]
    fn a_comment_that_names_the_reader_is_a_person_asking() {
        for (asks, named, subject, text) in [
            (true, true, "Ines Duarte mentioned you in a comment", "Ines Duarte mentioned you in \"Client deck\"\n\n\"@you can you check whether the 18% is before or after tax? It goes out tonight.\"\n\nOpen the document"),
            (true, true, "New comment on Checkout redesign", "Lena Ortiz commented on Checkout redesign\n\n@jordan.ellis could you swap the button colour before we show this?\n\nView comment"),
            (true, true, "Sun-hee Park tagged you", "Sun-hee Park tagged you in Hiring plan:\n\n> @Jordan which of these two should we interview first?\n\nOpen page"),
            (true, true, "Holiday budget: Marcus replied to your comment", "Marcus Bell replied to your comment\n\nYou: is row 12 counted twice?\nMarcus Bell: Should I take it out of your half or mine?\n\nReply"),
            (true, true, "Anton hat dich in einem Kommentar erwähnt", "Anton hat dich in \"Angebot\" erwähnt:\n\n\"@Jordan kannst du die Zahl auf Seite 3 noch prüfen?\""),
            (false, true, "Bram mentioned you in Meeting notes", "Bram mentioned you in a comment:\n\n\"Thanks to @Jordan for sorting this out so fast.\""),
            (false, false, "New comment on Checkout redesign", "Lena commented on Checkout redesign\n\n@viktor could you swap the button colour?\n\nView comment"),
            (false, false, "giveaway mentioned you in a comment", "giveaway mentioned you in a comment: \"@tinaa @mo88 @kit_e WIN a phone, tag 3 friends, are you in?\""),
            (false, false, "kat_runs liked your photo", "kat_runs and 13 others liked your photo. Want to see who?"),
        ] {
            let r = read(&tool(subject, text));
            assert_eq!((r.needs_you(), r.named), (asks, named), "{subject}: {r:?}");
        }
    }

    #[test]
    fn list_mail_with_a_day_and_a_loss_needs_the_reader() {
        for (asks, text) in [
            (true, "Every family must choose a time slot by 9 January; slots that aren't chosen will be given to other families."),
            (true, "Subscriptions for 2027 are £140 and must reach us by 15 January. Members who have not paid by that date lose their booking rights."),
            (true, "All cars have to be out of the garage by 7:00 on 11 January. Cars that are still there will be towed."),
            (false, "Tell us your favourite loaf by Sunday and you could win a mixer. Entries received after midnight will not be counted."),
            (false, "The glass exhibition closes on 10 January. Tickets for the walk must be booked before the day."),
            (false, "Thank you to everyone who has already paid the subscription for 2027."),
        ] {
            let r = read(&Message { subject: "December news", text, bulk: true, amount: text.contains('£'), first_name: "Jordan", ..Message::default() });
            assert_eq!(r.needs_you(), asks, "{text}: {r:?}");
        }
    }

    #[test]
    fn a_forward_handed_over_is_read_below() {
        const BELOW: &str = "---------- Forwarded message ----------\nFrom: Colin <colin@audit.example>\nSubject: Audit\n\nCould someone explain the three entries and send the invoices by 4 January?";
        for (asks, own) in [(true, "See below. This one is yours."), (true, "Over to you, please."), (false, "FYI, I've already answered this one for you."), (false, "Look at this!")] {
            let whole = format!("{own}\n\n{BELOW}");
            let r = read(&Message { subject: "Fwd: Audit", text: own, whole: &whole, first_name: "Jordan", addressed: Addressed::Directly, human: true, known: true, ..Message::default() });
            assert_eq!(r.needs_you(), asks, "{own}: {r:?}");
        }
    }

    #[test]
    fn a_long_sentence_is_quoted_from_where_it_asks() {
        let r = read(&Message { known: true, ..person("Your flowers", "We don't want to leave fresh arrangements on the wrong porch in freezing weather, so could you reply by Monday with the exact house number?") });
        assert_eq!(r.quote.as_deref(), Some("so could you reply by Monday with the exact house number?"));
        let r = read(&Message { known: true, ..person("Delivery window", "We tried calling twice about the courier drop-off window \u{2014} could you reply by Tuesday with the best time?") });
        assert_eq!(r.quote.as_deref(), Some("could you reply by Tuesday with the best time?"));
        let r = read(&Message { known: true, ..person("Goals", "Could you fill in the goals and rough sizing by Thursday?") });
        assert_eq!((r.why(), r.quote.as_deref()), (Some("Asks you to send something in"), Some("Could you fill in the goals and rough sizing by Thursday?")));
        // A friend asks, a company says.
        let half = "Total came out to $116 with tax, so your half is $58.";
        let r = read(&Message { known: true, amount: true, ..person("Mom & Dad photo book total", half) });
        assert_eq!((r.why(), r.quote.as_deref()), (Some("Asks you to pay something"), Some(half)));
        let r = read(&Message { amount: true, ..tool("Your payment failed", "Please update your payment method within 3 days. Your payment failed for $12.") });
        assert_eq!(r.why(), Some("Says you owe a payment"));
    }

    #[test]
    fn a_name_the_account_doesnt_have_is_still_the_readers() {
        const KEYS: &str = "Hi Jordy,\n\ncan you send me the keys by Friday?";
        const MINA: &str = "Hi Mina,\n\ncan you send me the keys by Friday?";
        let friend = |account, text| Message { first_name: account, known: true, ..person("keys", text) };
        // Sent to the reader alone: a nickname, a middle name, a pet name, and a name called in the middle.
        for account in ["Jonathan", "Jordan", "Jonatan", ""] {
            for text in [KEYS, MINA, "Hi Peter,\n\ncan you send me the keys by Friday?", "Hello Bear, could you ring me tonight?", "The gutter leaks again.\n\nPeter, can you bring the ladder on Saturday?"] {
                let r = read(&friend(account, text));
                assert!(r.needs_you(), "{account:?} {text}: {r:?}");
            }
        }
        // With others in To, a name is somebody else's only when it is one of theirs.
        for (needs, others, text) in [
            (false, &[("", "mina.cho@work.example")][..], MINA),
            (false, &[("Mina Cho", "mc77@work.example")], MINA),
            (true, &[("Mina Cho", "mina.cho@work.example")], KEYS),
            (true, &[("Tom Berg", "tom@work.example"), ("", "ana@work.example")], KEYS),
            (false, &[("Tom Berg", "tom@work.example"), ("Mina Cho", "mina@work.example")], "The gutter leaks again.\n\nMina, can you bring the ladder on Saturday?"),
            (true, &[("Tom Berg", "tom@work.example"), ("Mina Cho", "mina@work.example")], "The gutter leaks again.\n\nJordy, can you bring the ladder on Saturday?"),
        ] {
            for account in ["Jonathan", ""] {
                let r = read(&Message { others, ..friend(account, text) });
                assert_eq!(r.needs_you(), needs, "{account:?} {others:?} {text}: {r:?}");
            }
        }
        // Among many, being called by any name of one's own is being asked.
        let many = [("", "tom@work.example"), ("", "ana@work.example"), ("", "lee@work.example"), ("", "sam@work.example")];
        assert!(read(&Message { others: &many, addressed: Addressed::Among, ..friend("Jonathan", KEYS) }).needs_you());
        // A copy stays a copy.
        assert!(!read(&Message { others: &many, addressed: Addressed::Copied, ..friend("Jonathan", KEYS) }).needs_you());
        // An old address that forwards isn't known as the reader's, and "Jordy" isn't its name either.
        assert!(read(&Message { others: &[("", "jellis@school.example")], addressed: Addressed::NotNamed, ..friend("Jonathan", KEYS) }).reasons.iter().all(|r| r.code != "greets_other"));
    }

    #[test]
    fn a_mention_under_another_handle_is_still_the_readers() {
        const ASKS: &str = "Ines Duarte mentioned you in \"Client deck\"\n\n\"@jordy can you check slide 7 before tonight?\"\n\nOpen the document";
        for account in ["Jonathan", ""] {
            assert!(read(&Message { first_name: account, ..tool("Ines Duarte mentioned you in a comment", ASKS) }).needs_you(), "{account:?}");
            // Only followed, and somebody else is named.
            assert!(!read(&Message { first_name: account, ..tool("New comment on Client deck", "Ines commented on Client deck\n\n@viktor can you check slide 7?\n\nView comment") }).needs_you(), "{account:?}");
        }
    }

    /// Ways of asking, each in words the rules have no list for.
    #[test]
    fn asking_is_told_by_the_shape_of_the_sentence() {
        let auto = |text| tool("About your request", text);
        for (asks, m) in [
            // Somebody names what they lack.
            (true, person("Rex on Tuesday", "Rex is booked in for Tuesday. I also need to know whether he still gets the drops, since it changes the dose.")),
            (true, auto("We have everything except the receipt from the garage. Claims with missing papers are closed after 30 days.")),
            (false, person("Closing early", "We need to close early on Friday because of the snow. The shop opens again on Monday.")),
            // An order without "please", with a day on it.
            (true, auto("Mara Quist would like to trade her Sunday with yours.\n\nThe offer ends tomorrow at noon.\n\nAccept or decline in the app.")),
            (true, Message { bulk: true, addressed: Addressed::NotNamed, ..auto("The electrician has to get into every flat. If you are away, leave a key with the caretaker by the evening of the 9th. Flats he cannot enter will be charged for a second visit.") }),
            (false, auto("- Cover the basket with a towel tonight.\n- Keep the kitchen door shut.\n\nWe look forward to seeing you both. You are completely confirmed.")),
            (false, Message { bulk: true, ..auto("Grab a coffee and join the walk before Friday. Take the family, leave the car at home.") }),
            // An answer is wanted.
            (true, auto("The group closes at 13:00 tomorrow.\n\nPlease let us know in the app today who fetches your child.")),
            (true, person("An evening in May", "We run a small evening and wondered whether you would play for half an hour on 9 May.")),
            (false, Message { known: true, ..person("Pictures", "Here they are. Let me know if you want the large ones.") }),
            // Questions asked of the air.
            (false, Message { known: true, ..person("cat report", "Cat fed, plants watered. Who's a good boy? Certainly not him, he bit me.") }),
            (false, person("Thank you", "They still talk about it. Would you believe that two of them have already applied?")),
            (false, Message { known: true, ..person("Agenda", "1. Where do we stand on the cover?\n2. Do we need a second printer?\n\nNothing to prepare, we'll talk on Monday.") }),
        ] {
            let r = read(&m);
            assert_eq!(r.needs_you(), asks, "{}: {r:?}", m.text);
        }
    }

    #[test]
    fn silence_taken_for_an_answer_asks_for_one() {
        const TEXT: &str = "I only have eight names. If I don't hear from you by Friday noon I will take it that yours isn't playing.";
        assert!(read(&Message { known: true, ..person("U11s this weekend", TEXT) }).needs_you());
        // A seller's last try.
        assert!(!read(&person("Re: your pipeline", "I know you're busy. If I don't hear back I'll assume the timing isn't right and close your file.")).needs_you());
    }

    #[test]
    fn what_runs_out_or_is_blocked_needs_the_reader() {
        for (family, subject, text) in [
            (Some(Family::Renewal), "ellis.example expires in 5 days", "Automatic renewal is off for ellis.example. The domain expires on 29 December. After that your website stops working."),
            (Some(Family::Security), "Your card has been blocked", "We noticed two payments that don't look like yours and blocked your card. It stays blocked until you confirm them."),
            (Some(Family::Payment), "We could not collect your payment", "Your direct debit of £64.10 was refused by your bank. A second refusal costs £15."),
            (Some(Family::Submission), "A new letter in your mailbox", "Request for missing documents, return 2025. The deadline to answer is 15 January 2027."),
            (None, "ellis.example renews on 21 December", "The domain renews automatically on 21 December. You don't need to do anything."),
            (None, "Your new card is on its way", "The old one is blocked, as you asked. You don't have to do anything."),
            (None, "Your free trial ends tomorrow", "Subscribe now to keep watching and get 3 months at half price."),
        ] {
            let r = read(&Message { amount: text.contains('£'), ..tool(subject, text) });
            assert_eq!(r.needs_you().then_some(r.family).flatten(), family, "{subject}: {r:?}");
        }
    }

    #[test]
    fn small_print_is_not_an_alert() {
        let r = read(&Message {
            subject: "Your receipt",
            text: "Total paid $26.40\nThanks for dining local!\nIf you did not make this purchase or notice unauthorized use of your card, contact us immediately.\n",
            amount: true,
            addressed: Addressed::Directly,
            ..Message::default()
        });
        assert!(!r.needs_you(), "{r:?}");
    }

    #[test]
    fn a_person_asking_with_a_deadline_needs_you_and_is_quoted() {
        let r = read(&person("Re: PR 914", "Pushed the fix. Could you give it a quick review before we cut the release at 3pm?\n\nThanks!\nSonia"));
        assert!(r.needs_you(), "{r:?}");
        assert_eq!(r.quote.as_deref(), Some("Could you give it a quick review before we cut the release at 3pm?"));
    }

    #[test]
    fn copied_or_greeting_someone_else_does_not() {
        let text = "Hi Nora,\n\nCould you sign the order form by Friday so we can close it?\n";
        assert!(!read(&Message { addressed: Addressed::Copied, ..person("Order form", text) }).needs_you());
        assert!(read(&Message { others: &[("Nora Lind", "nora@work.example")], ..person("Order form", text) }).reasons.iter().any(|r| r.code == "greets_other"));
    }

    #[test]
    fn an_impostor_never_needs_you() {
        let mail = person("Quick favour", "Hi Jordan,\nCould you buy four gift cards and please send the codes by 3pm so I can hand them out?\n");
        let r = read(&Message { impostor_warns: true, due_ms: Some(1), ..mail });
        assert!(!r.needs_you(), "{r:?}");
        assert_eq!(r.reasons[0].code, "impostor");
    }

    #[test]
    fn every_phrase_fits_the_list() {
        let source = include_str!("asks.rs");
        let phrases: Vec<&str> = source.lines().filter(|l| l.trim_start().starts_with("add(\"")).filter_map(|l| l.split('"').nth(3)).collect();
        assert!(phrases.len() >= 20, "found {}", phrases.len());
        for p in phrases {
            assert!(p.chars().count() <= PHRASE_MAX, "{p}");
        }
    }

    #[test]
    fn a_bill_off_autopay_needs_you_and_one_on_it_does_not() {
        let bill = |text| read(&Message { subject: "Your water bill is ready", text, addressed: Addressed::Directly, amount: true, due_ms: Some(2), sent_ms: 1, ..Message::default() });
        let by_hand = bill("Total Amount Due: $136.45\nAuto-Pay Enrollment: NOT ENROLLED\nPlease submit payment online before Dec 30 to avoid a late fee.\n");
        assert!(by_hand.needs_you(), "{by_hand:?}");
        let automatic = bill("Total Amount Due: $136.45\nThis will be charged to your saved card automatically on Dec 30.\n");
        assert!(!automatic.needs_you(), "{automatic:?}");
    }

    /// Ordinary mail, in the words people and companies use. Each line was once read wrongly.
    #[test]
    fn plain_cases() {
        let me = Message { first_name: "Jordan", addressed: Addressed::Directly, sent_ms: 1, ..Message::default() };
        let friend = Message { human: true, known: true, ..me };
        let bill = Message { amount: true, due_ms: Some(9), ..me };
        let cases: &[(bool, Message<'_>, &str, &str)] = &[
            (true, friend, "Lunch Thursday?", "Hey, are you free for lunch Thursday at noon?"),
            (true, friend, "contract", "Sorry, can you resend the contract by Friday?"),
            (true, friend, "form", "Dear Dr. Ellis, can you confirm the time by Friday?"),
            (true, friend, "draft", "Hi Jordan,\n\nIf you have a moment, could you review the draft by Friday?"),
            (true, friend, "numbers", "Could you send me the numbers, if possible?"),
            (true, friend, "comments", "There are 3 unresolved comments on your PR. Could you fix them before 3pm?"),
            (true, friend, "contract", "I went through the contract and found two issues. Could you send over the revised version by 5pm?"),
            (true, friend, "talk", "Could you review the 3 talking points before Friday?"),
            (true, friend, "api", "Could you check the API endpoints we changed?"),
            (true, friend, "policy", "Hi Jordan,\n\nI updated the privacy policy draft.\nCould you please sign off before 5pm Friday so we can publish?"),
            (true, Message { first_name: "Jonathan", ..friend }, "PR", "Hi Jon,\n\nCould you review this PR today?"),
            (true, friend, "Sunday", "Mum says she can take Pip on Sunday afternoon if we want to go to the cinema. Anything you want to see?"),
            (true, friend, "Option B sign-off needed by 5 PM", "Agreed. The breakdown totals $4,800/mo with Stratus at $2,820 net.\n\nJordan, can you give final sign-off on Option B by 5:00 PM today before we lock tomorrow's deck?"),
            (false, friend, "Sunday", "Mum says she can take Pip on Sunday afternoon if we want to go to the cinema."),
            (true, friend, "file", "Did you send the file?\u{200F}"),
            (true, friend, "sign-off", "Can everyone confirm Option B before 5 PM?"),
            (true, bill, "Payment failed", "We tried to automatically charge your card on file ($49.00), but payment failed. Please update your payment method by Friday."),
            (true, bill, "Invoice #4821", "Subtotal: $350.00\nAmount Paid: $0.00\nAmount Due: $350.00\nDue by Jan 5, 2027 to avoid a late fee."),
            (true, bill, "Invoice 1042", "Subtotal $3,000\nTax $420\nTotal $3,420\nDue date: Jan 5, 2027"),
            (true, bill, "Payment declined", "Your payment of $49.00 was declined. Your service will be suspended unless resolved by Dec 30."),
            (true, bill, "Payment declined", "Dear Member,\n\nYour payment of $140.00 was declined. Please update your payment method by Friday."),
            (true, bill, "Your water bill", "Acme Water\n\nView in browser\n\nTotal Amount Due: $136.45. Please pay before Dec 30 to avoid a late fee.\n"),
            (true, Message { amount: true, ..me }, "Zahlung fehlgeschlagen", "Der Betrag von 49,00 EUR konnte nicht abgebucht werden. Bitte überweisen Sie bis zum 5. Januar."),
            (true, me, "Your account is locked", "We locked your account due to suspicious activity. Access remains paused until this is resolved."),
            (true, me, "Your account is locked", "We locked your account after failed sign-in attempts. Reference 48291043. Please verify your identity."),
            (true, me, "Expense", "Tom's expense claim requires your approval."),
            (true, Message { addressed: Addressed::Copied, bulk: true, threaded: true, ..me }, "[org/app] Fix login (PR #12)", "@sam requested your review on #12.\n\nMerge blocked until review."),
            (false, me, "Winter timetable", "We are sorry for the unexpected delay to the winter timetable."),
            (false, me, "Your order", "Your backorder is on hold until the new stock arrives next week."),
            (false, me, "Trail news", "Rangers saw a suspicious number of wet boots this week."),
            (false, me, "Spotify", "Sua assinatura foi renovada com sucesso."),
            (false, me, "Monthly statement", "Please sign-in to view your December statement."),
            (true, Message { amount: true, ..me }, "Facture", "Bonjour Monsieur,\n\nMontant dû : 120,00 EUR à régler avant le 4 janvier."),
            (true, me, "Your card on file has expired", "The Visa ending in 1820 on your coffee subscription has expired. Update your payment details before Jan 2 so your next roast isn't skipped."),
            (true, Message { amount: true, ..me }, "Copay payment declined", "Your $35.00 copay payment on card ending 4242 was declined. Please update your payment method in the patient portal."),
            (true, bill, "January Rent Reminder", "Dear Resident,\n\nJanuary rent of $2,450.00 is due on Jan 1, 2027. A $100 late fee applies after Jan 5."),
            (true, Message { addressed: Addressed::Copied, bulk: true, threaded: true, ..me }, "[org/app] Fix login (PR #1422)", "@maya requested your review on #1422.\n\nView it on the web."),
            (true, Message { addressed: Addressed::Copied, bulk: true, threaded: true, ..me }, "Re: [org/app] Pool size (#1419)", "@sam commented on #1419:\n@jordan can you check if max_connections=50 is safe for the replica?"),
            (true, friend, "Budget", "Does the budget look right?"),
            (true, friend, "Lunch", "Want to grab Thai around 12:30"),
            (true, friend, "Q1", "Hi Jordan,\n\nCould you approve the Q1 invoice by Friday, if everything looks right?"),
            (true, friend, "bug", "Hey Jordan, quick bug from QA right before we deploy.\nCan you check why the unsubscribe button is broken before 3pm?"),
            (true, Message { addressed: Addressed::Among, ..friend }, "Q4", "Hi Jordan,\n\nCould you send the Q4 numbers?"),
            (true, Message { addressed: Addressed::Among, ..friend }, "logs", "Jordan can you check the staging logs today?"),
            (false, Message { addressed: Addressed::Among, ..friend }, "deck", "Copying Jordan, can we make sure Sam reviews the deck by Friday?"),
            (false, me, "Refund processed", "Your refund of $42.00 is on the way. Please expect your refund within 5 business days."),
            (false, me, "Release notes", "Here is everything you need to know before Monday."),
            (false, me, "Holiday hours", "Please kindly note that our office will be closed until Monday."),
            (false, me, "Info", "Veuillez noter que la salle sera fermée avant vendredi."),
            (false, friend, "Weather", "I don't think there's any chance of rain tomorrow, should be sunny!"),
            (false, friend, "Fotos", "Hier kannst du dir die Fotos von gestern anschauen!"),
            (false, friend, "Fotos", "Ya puedes ver las fotos de la cena de ayer!"),
            (false, me, "Order shipped", "Your order has shipped. If you did not make this purchase or notice an unusual sign-in, contact us if you have a question."),
            (false, friend, "Re: contract", "Sounds good, thanks!\n\nFrom: Sonia Park <sonia@acme.example>\nDate: Wednesday, Dec 23, 2026 at 3:00 PM\n\nCould you please sign and return the contract by Friday?"),
            (false, me, "Out for delivery: your parcel arrives today", "Your parcel is out for delivery and arrives today by 8pm. A signature may be required. Track your parcel."),
            (false, me, "Arriving today", "Good news! Your package is out for delivery. Signature required on delivery."),
            (false, Message { bulk: true, ..me }, "Your order is on its way", "Your parcel is on its way and should arrive tomorrow. If we miss you, we'll try again the next day."),
            (false, me, "Delivered", "Your parcel was delivered at 2:14pm. It was left with a neighbour. If you can't find it, contact us."),
            (false, me, "Your parcel is delayed", "Your delivery is running late because of the weather. It will now arrive on Thursday."),
            (false, me, "Your return has arrived", "We've received your returned parcel and issued your refund."),
            (false, me, "Customs cleared", "Your parcel has cleared customs and is on its way to you."),
            (false, me, "Held at your pickup point", "Your parcel is ready to collect whenever suits you from the shop on Mill Road."),
            (true, me, "We missed you", "We tried to deliver your parcel today but nobody was home. Please choose a new delivery day by Friday or it will be returned to the sender."),
            (true, me, "Delivery attempt failed", "Our driver couldn't deliver your parcel. Please rebook your delivery online."),
            (true, Message { amount: true, ..me }, "Customs fee due", "Your parcel is being held by customs. Pay the £12.40 customs charge before 28 December so we can deliver it."),
            (true, me, "Address needed", "We can't deliver your parcel because the address is incomplete. Please confirm your flat number so we can send it out."),
            (true, me, "Action needed for your delivery", "The driver could not find your address. Update your delivery details within 3 days or the parcel goes back to the sender."),
            (true, Message { bulk: true, ..me }, "Final notice: parcel waiting", "Your parcel has been waiting at the depot for 10 days. Collect it by Saturday or it will be returned to sender."),
            (true, me, "Zustellung nicht möglich", "Ihr Paket konnte nicht zugestellt werden. Bitte wählen Sie bis Freitag einen neuen Termin."),
            (true, me, "Livraison impossible", "Votre colis n'a pas pu être livré. Merci de choisir un nouveau créneau avant vendredi."),
            (true, me, "No hemos podido entregar tu paquete", "No hemos podido entregar tu paquete. Elige otra fecha antes del viernes."),
            (true, me, "Delivery on hold", "Your delivery is on hold: we need a gate code to get in. Reply with the code so the driver can come tomorrow."),
            (false, me, "Out for delivery today (21+ signature required): VF-6019482", "Your parcel is on the van and arrives by 8pm. Someone over 21 has to be in."),
            (true, me, "Balance due: $35.00", "You have an unpaid patient balance of $35.00 from your November visit. Please log in to pay online."),
            (false, me, "Your storage summary", "Zero failed login attempts from unfamiliar locations were recorded in the past 30 days."),
            (false, me, "Completed: Please sign the bike storage addendum", "Everybody has signed. A copy is attached."),
            (true, me, "Personal access token expires in 3 days", "Your personal access token will expire on December 20. Generate a replacement before it stops working."),
            (true, me, "Owner approval needed before Dec 20: workspace migration", "The migration of your workspace is ready. As its owner you decide whether it starts."),
            (true, me, "Expense report EXP-4091 awaiting Engineering approval", "Report total $192.40. Any one of the approvers can release it."),
            (true, me, "2 pending seat requests on your workspace", "Two people asked for a seat. Seats are billed monthly."),
            (false, me, "Approval received: expense report EXP-4091", "Your report was approved and will be paid with the next salary."),
            (false, me, "Your order is delayed", "Due to unexpected weather delays, your package will arrive Thursday."),
            (false, me, "Build failed", "An unexpected error occurred during staging deploy."),
            (false, me, "Library notice", "Your reserved book is now on hold for pickup at Central Branch."),
            (false, me, "Weekly notes", "CAUTION: This email originated from outside of the organization.\n\nHere are this week's project notes."),
            (false, me, "Your receipt", "Total: $26.40.\nAlways watch out for suspicious links and never share your password."),
            (false, me, "Updated event: Standup", "The meeting time was changed from 2pm to 3pm."),
            (false, me, "Bezorgupdate", "Door ongebruikelijke drukte kan uw bestelling vertraging oplopen."),
            (false, Message { bulk: true, ..me }, "Issue 42", "An unexpected turn in AI chips before the end of the quarter."),
            (false, friend, "status", "Before I sign off for the weekend, here is the status update."),
            (false, me, "Tracking", "The carrier is requesting 24 hours to update tracking details."),
            (false, friend, "report", "Just letting you know I submitted the Q4 report."),
            (false, friend, "Maya", "Just FYI, I'll fill in for Maya while she's out next week."),
            (false, friend, "talk", "Quick update: my talk proposal was declined, so I won't be going."),
            (false, friend, "hi", "A catch-up coffee is long overdue!"),
            (false, friend, "Re: dinner", "Glad to hear that time works for you!"),
            (false, bill, "Your statement", "Balance Due: $0.00\nDue by Jan 15, 2027.\nThank you for being a customer."),
            (false, Message { bulk: true, ..me }, "Survey", "Tell us how we did.\nBest, Anders"),
            (false, friend, "Re: order", "Sounds good!\n\nOn Tue, Dec 15, 2026 at 6:02 PM Jordan Ellis\n<jordan@example.com> wrote:\nCould you sign the order form by Friday so we can close it?\n"),
        ];
        let wrong: Vec<String> = cases.iter().filter_map(|(want, m, subject, text)| {
            let r = read(&Message { subject, text, ..*m });
            (r.needs_you() != *want).then(|| format!("want {want}: {text:?} -> {} {:?}", r.points, r.reasons.iter().map(|x| x.code).collect::<Vec<_>>()))
        }).collect();
        assert!(wrong.is_empty(), "{} of {} wrong:\n{}", wrong.len(), cases.len(), wrong.join("\n"));
    }

    #[test]
    fn a_bill_that_pays_itself_is_told_from_one_that_does_not() {
        assert!(collects_itself("Your bill is £96.21. We'll collect it by Direct Debit on 28 December."));
        assert!(!collects_itself("Your bill is £96.21. Auto-Pay Enrollment: NOT ENROLLED"));
        assert!(!collects_itself("Your bill is £96.21. Please pay by 28 December."));
    }

    #[test]
    fn a_limit_needs_a_day_a_date_or_a_time() {
        for yes in ["by friday", "before december 28", "no later than 5 pm", "by 17:00", "bis zum 5. januar", "antes del 23 de diciembre", "by end of day", "12月21日までに", "by may 15", "by 12/31", "bis 31.12.2026", "before 2026-12-31", "by the end of the week", "before friday's meeting", "sous 48 heures", "innerhalb von 24 stunden", "by dec. 30"] {
            assert!(has_limit(yes), "{yes}");
        }
        for no in ["before we decide", "by separate email", "more than a decade ago", "before you may proceed", "by 100ppm", "avant mon départ", "before i sat down", "passed by 3:1"] {
            assert!(!has_limit(no), "{no}");
        }
    }

    #[test]
    fn people_are_told_from_companies() {
        for (name, address) in [("Sonia Park", "sonia@acme.example"), ("Sonia Park", "sonia@park.example"), ("Kim Lee", "k@kimlee.example"), ("田中 太郎", "tanaka@mail.example"), ("Alex Chen", "alex@alexchen.example"), ("Park, Sonia", "sonia.park@acme.example")] {
            assert!(is_person(name, address), "{name}");
        }
        for (name, address) in [("Swiftparcel", "swiftparcel@mail.example"), ("Harbor Bank", "alerts@harborbank.example"), ("Forge Support", "forge@forge.example"), ("Maya from Bento", "hello@bento.example"), ("Google Calendar", "calendar-notification@google.example"), ("Uber Eats", "uber@uber.example"), ("楽天カード", "no-reply@mail.example")] {
            assert!(!is_person(name, address), "{name}");
        }
    }

    #[test]
    fn odd_text_is_read_without_a_fault_and_quickly() {
        let long = "abc. ".repeat(100_000);
        for text in ["", "\r\n\r\n", "İİİ? 你好。", "\u{200F}שלום, תוכל לאשר?", "???", "On", ".", long.as_str()] {
            let _reading = read(&person("", "").with(text));
        }
    }

    #[test]
    fn a_quoted_question_is_not_asked_again() {
        let r = read(&person("Re: dinner", "Sounds good, see you then!\n\nOn Tue, Dec 15, 2026 at 6:02 PM Jordan Ellis wrote:\n> Could you please confirm the table by Friday?\n"));
        assert!(!r.needs_you(), "{r:?}");
    }

    #[test]
    fn a_withdrawn_request_does_not() {
        let r = read(&person("Re: Can you review the RFC?", "Hey Jordan, scratch that! We moved the work to next quarter."));
        assert!(!r.needs_you(), "{r:?}");
    }

    #[test]
    fn greeting_reads_a_name_only_when_there_is_one() {
        assert_eq!(greeted("Hi Nora,\ntext").as_deref(), Some("nora"));
        assert_eq!(greeted("Hey just checking in"), None);
        assert_eq!(greeted("Total: $4"), None);
    }
}
