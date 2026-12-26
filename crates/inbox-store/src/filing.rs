//! Filing provider mail into bundles on evidence the mail carries. A conversation is bundled
//! only when its headers, Gmail's own category labels or its sender's address say it was sent
//! by a program or to many people. Mail the person wrote in, or from someone they have written
//! to, is never bundled. Synthetic demo mail keeps the category it was made with.
use crate::Result;
use inbox_source::Signals;
use rusqlite::{OptionalExtension, Transaction, params};
use std::collections::{BTreeSet, HashMap};

/// What a conversation's newest message from someone else says about it.
#[derive(Debug, Default)]
pub struct Evidence {
    /// The category the source suggested at sync (Gmail: from labels and List-Id).
    pub hint: String,
    /// The person wrote a message in it.
    pub yours: bool,
    /// The person has written to its sender before.
    pub known: bool,
    pub sender: Option<String>,
    pub sender_name: String,
    pub subject: String,
    /// Gmail category labels on the newest message from someone else.
    pub labels: BTreeSet<String>,
    pub signals: Signals,
    pub messages: usize,
    /// Distinct senders other than the person.
    pub others: usize,
}
fn local_base(address: &str) -> (String, String) {
    let (local, domain) = address.rsplit_once('@').unwrap_or((address, ""));
    let base = local.split('+').next().unwrap_or(local).to_ascii_lowercase();
    (base, domain.to_ascii_lowercase())
}
fn any(hay: &str, words: &[&str]) -> bool {
    words.iter().any(|w| hay.contains(w))
}
fn no_reply(base: &str) -> bool {
    let b = base.replace(['-', '_', '.'], "");
    b.starts_with("noreply") || b.starts_with("donotreply") || b.ends_with("noreply") || matches!(b.as_str(), "mailerdaemon" | "postmaster") || b.starts_with("bounce")
}
/// Whether an account's name is one person's. The app itself names accounts "Google" or by the part
/// before the @ when nothing else is given. When in doubt it isn't: that costs a few points at worst,
/// and a wrong name costs the person their mail.
fn is_a_persons(name: &str, address: &str) -> bool {
    const NOT_ONE: &[&str] = &[
        "family", "familie", "famille", "familia", "famiglia", "household", "haushalt", "team", "office", "the", "and", "und", "et", "mail", "email", "inbox", "info", "admin", "account", "accounts", "contact", "hello", "support", "sales", "studio", "shop", "store", "club",
        "group", "company", "inc", "llc", "ltd", "gmbh", "personal", "work", "private", "privat", "main", "primary", "home", "school", "university", "uni", "old", "new", "test", "business", "backup", "default",
        // Mail providers, as an account is named after them.
        "google", "gmail", "googlemail", "outlook", "microsoft", "hotmail", "live", "exchange", "icloud", "apple", "yahoo", "ymail", "aol", "fastmail", "proton", "protonmail", "imap", "zoho", "gmx", "yandex", "tuta", "tutanota", "posteo", "mailbox", "comcast", "xfinity", "verizon", "naver", "qq",
    ];
    let words: Vec<String> = name.split_whitespace().map(|w| w.trim_matches(|c: char| !c.is_alphanumeric()).to_lowercase()).filter(|w| !w.is_empty()).collect();
    let user = address.split('@').next().unwrap_or_default().to_lowercase();
    // "jellis" at jellis@…, typed as it is in the address, and "Jordan.Ellis" however it is typed.
    // "Jordan" at jordan@… is a name, and so is "Mary-Jane" at mj@….
    let one = name.trim();
    let user_name = words.len() == 1 && ((words[0] == user && (!one.starts_with(char::is_uppercase) || one.contains('-'))) || one.trim_end_matches('.').contains(['.', '_']));
    !words.is_empty() && !user_name && !name.contains(['@', '&', '+']) && !name.contains(|c: char| c.is_ascii_digit()) && !words.iter().any(|w| NOT_ONE.contains(&w.as_str()))
}
/// A mailbox name that only a program sends from.
fn program_box(base: &str) -> bool {
    let b = base.replace(['-', '_', '.'], " ");
    b.split(' ').any(|w| {
        matches!(
            w,
            "notification" | "notifications" | "notify" | "alert" | "alerts" | "system" | "security" | "verify" | "verification"
                | "health" | "monitor" | "monitoring" | "status" | "service" | "billing" | "invoice" | "invoices" | "receipt"
                | "receipts" | "orders" | "order" | "shipping" | "shipment" | "delivery" | "payments" | "statements" | "automated"
                | "bot" | "robot" | "jobs" | "reports" | "report" | "analytics" | "accounts" | "account" | "updates" | "builds"
                | "ci" | "deploy" | "calendar" | "result" | "results" | "feedback" | "support" | "customerservice" | "anomalydetection" | "freetier"
        )
    }) || b.contains("notification") || b.contains("failed payments")
}
/// A mailbox name that newsletters and campaigns come from.
fn broadcast_box(base: &str) -> bool {
    let b = base.replace(['-', '_', '.'], " ");
    b.split(' ').any(|w| {
        matches!(
            w,
            "news" | "newsletter" | "newsletters" | "digest" | "weekly" | "daily" | "editor" | "editors" | "stories" | "hello" | "hi"
                | "team" | "info" | "community" | "product" | "marketing" | "promo" | "promotions" | "offers" | "deals" | "sale"
                | "shop" | "store" | "email" | "emails" | "mail" | "member" | "members" | "rewards" | "contact" | "events" | "learn"
        )
    })
}
/// A sending subdomain of an email service ("email.brand.com", "news.brand.com").
fn bulk_domain(domain: &str) -> bool {
    let first = domain.split('.').next().unwrap_or("");
    domain.matches('.').count() >= 2
        && matches!(
            first,
            "mail" | "email" | "e" | "em" | "emails" | "news" | "newsletter" | "newsletters" | "marketing" | "promo" | "info"
                | "updates" | "notify" | "notifications" | "alerts" | "send" | "comms" | "communications" | "engage" | "hello"
                | "go" | "m" | "msg" | "mailer" | "mailing" | "campaign" | "campaigns" | "reply" | "bounce" | "creators" | "selections"
                | "rewards" | "from" | "team" | "beauty" | "shared1"
        )
}
fn bracket_tag(subject: &str) -> bool {
    let s = subject.trim_start();
    let s = ["re:", "fwd:", "fw:"].iter().fold(s, |s, p| {
        if s.get(..p.len()).is_some_and(|h| h.eq_ignore_ascii_case(p)) { s[p.len()..].trim_start() } else { s }
    });
    s.strip_prefix('[').and_then(|r| r.find(']')).is_some_and(|e| (1..60).contains(&e))
}
/// A bundle and the evidence for it, as short phrases a client can show.
pub fn classify(e: &Evidence) -> (&'static str, Vec<&'static str>) {
    if e.yours {
        return ("People", vec!["you wrote in it"]);
    }
    if e.known {
        return ("People", vec!["you have written to them"]);
    }
    let (base, domain) = e.sender.as_deref().map(local_base).unwrap_or_default();
    let subject = e.subject.to_lowercase();
    let label = |l: &str| e.labels.contains(l);
    // Google Groups and LinkedIn rewrite From to "Someone via Group": list headers then
    // describe the group, not the person who wrote.
    let relayed = crate::text::relayed(&e.sender_name);
    let s = e.signals;
    let legacy_list = !s.known && e.hint == "Newsletters";
    let listish = !relayed && (s.list || legacy_list);
    let headers_bulk = !relayed && (s.unsubscribe || s.bulk || s.campaign);
    let noreply = no_reply(&base);
    let program = program_box(&base);
    let broadcast = broadcast_box(&base);
    let esp = bulk_domain(&domain);
    let tag = bracket_tag(&e.subject);
    let social_words = any(&subject, &["viewed your profile", "followed you", "new follower", "mentioned you", "see what @", "posted:", "liked your", "commented on your", "connection request", "wants to connect"]);
    let alert_words = any(&subject, &[
        "alert", "action required", "action may be required", "security", "sign in", "sign-in", "signin", "log in", "login", "verify",
        "verification", " code", "password", "your account", "failed", "failure", "unsuccessful", "expired", "expires", "expiring",
        "limit", "usage", "report", "reminder", "invitation", "invited", "requested", "approved", "published", "deployed", "deploy",
        "build", "ready", "submitted", "received", "payout", "dispute", "suspended", "new login", "access token", "permissions",
        "unstable", "outage", "degraded", "incident", "back to normal", "maintenance", "pull request", "merged", "issue", "commented",
        "review", "setup", "set up", "confirm your", "welcome to", "renew", "domain", "certificate", "quota", "storage",
    ]);
    let automated = label("social") || label("promotions") || label("updates") || label("forums")
        || listish || headers_bulk || s.auto || s.reply_token || noreply || program || esp
        || e.hint == "Promotions" || e.hint == "Social" || social_words || (tag && alert_words);
    if !automated {
        return ("People", vec!["no sign it was sent in bulk"]);
    }
    let mut why = vec![];
    if label("social") || e.hint == "Social" {
        return ("Social", vec!["Gmail filed it under Social"]);
    }
    if social_words {
        return ("Social", vec!["social network activity"]);
    }
    let delivery = any(&subject, &["shipped", "shipment", "out for delivery", "tracking number", "delivery attempt", "missed you"])
        || (any(&subject, &["delivered", "on the way", "on its way", "arriving", "package"]) && any(&subject, &["order", "package", "item", "parcel"]));
    if delivery && !tag {
        return ("Deliveries", vec!["a shipping update from a mail program"]);
    }
    let receipt = any(&subject, &["receipt", "invoice", "your order", "order confirmation", "order #", "payment received", "payment confirmation", "thanks for your purchase", "thank you for your purchase", "bill for", "your bill", "statement is ready", "subscription payment", "order is confirmed", "has been confirmed", "ordered "]);
    if receipt && !tag {
        return ("Receipts", vec!["a receipt from a mail program"]);
    }
    let promo_words = any(&subject, &[
        "% off", "sale", "deal", "black friday", "cyber", "discount", "coupon", "promo", "save up to", "free shipping", "cash back",
        "cashback", "limited time", "last chance", "ends tonight", "ends soon", "exclusive", "offer", "gift", "flash", "bogo",
        "% back", "top picks", "picks for you", "you might like", "new arrivals", "just in", "collection", "shop ", "$0 delivery", "early access",
    ]);
    if label("promotions") || e.hint == "Promotions" {
        return ("Promotions", vec!["Gmail filed it under Promotions"]);
    }
    if promo_words && (headers_bulk || broadcast || esp || noreply || label("updates")) {
        return ("Promotions", vec!["a sale or offer sent in bulk"]);
    }
    // Notification or newsletter: weigh what a program sends against what a list sends.
    let mut notify = 0;
    let mut news = 0;
    if s.auto {
        notify += 2;
        why.push("Auto-Submitted");
    }
    if s.reply_token {
        notify += 2;
        why.push("per-conversation reply address");
    }
    if noreply || program {
        notify += 1;
        why.push("sent from a program's address");
    }
    if tag {
        notify += 1;
        why.push("[tagged] subject");
    }
    if alert_words {
        notify += 1;
    }
    if e.messages > 1 && e.others >= 1 && (listish || label("forums")) {
        notify += 1;
        why.push("an ongoing thread");
    }
    if label("forums") {
        notify += 1;
    }
    if !relayed && s.unsubscribe && !s.reply_token {
        news += 1;
        why.push("List-Unsubscribe");
    }
    if !relayed && (s.bulk || s.campaign) {
        news += 1;
    }
    if broadcast {
        news += 1;
    }
    if esp {
        news += 1;
        why.push("a bulk-mail sending domain");
    }
    if listish && !tag && e.messages == 1 {
        news += 1;
        why.push("List-Id");
    }
    if notify >= 1 && notify >= news {
        why.retain(|w| !matches!(*w, "List-Unsubscribe" | "List-Id" | "a bulk-mail sending domain"));
        if why.is_empty() {
            why.push("sent by a program");
        }
        return ("Notifications", why);
    }
    if news >= 1 {
        why.retain(|w| matches!(*w, "List-Unsubscribe" | "List-Id" | "a bulk-mail sending domain"));
        if why.is_empty() {
            why.push("sent to a list");
        }
        return ("Newsletters", why);
    }
    if label("updates") {
        return ("Notifications", vec!["Gmail filed it under Updates"]);
    }
    ("People", vec!["no clear sign which bundle"])
}
impl crate::Store {
    /// What a message's headers said about how it was sent. None when they were never read.
    pub fn sent_signals(&self, a: &str, entry: &str) -> Result<Option<Signals>> {
        if !self.has_table("mail_signals")? {
            return Ok(None);
        }
        let bits = self.db.prepare_cached("SELECT bits FROM mail_signals WHERE a=?1 AND entry=?2")?.query_row(params![a, entry], |r| r.get::<_, i64>(0)).optional()?;
        Ok(bits.map(Signals::from_bits).filter(|s| s.known))
    }
    /// The first name an account signs with ("Jordan"), or "" when it has none or isn't a person's:
    /// a user name ("jellis") or a household's ("Ellis Family") says nothing of what they are called.
    pub fn own_first_name(&self, a: &str) -> Result<String> {
        let found: Option<(Option<String>, Option<String>)> = self.db.prepare_cached("SELECT identity_name,endpoint FROM accounts WHERE id=?1")?.query_row([a], |r| Ok((r.get(0)?, r.get(1)?))).optional()?;
        let (name, address) = found.unwrap_or_default();
        let (name, address) = (name.unwrap_or_default(), address.unwrap_or_default());
        if !is_a_persons(&name, &address) {
            return Ok(String::new());
        }
        // A directory writes "Ellis, Jordan".
        let given = name.split_once(',').map_or(name.as_str(), |(_, given)| given);
        let title = |w: &&str| matches!(w.trim_end_matches('.').to_lowercase().as_str(), "dr" | "mr" | "mrs" | "ms" | "mx" | "prof" | "sir");
        let first = given.split_whitespace().find(|w| !title(w)).unwrap_or("");
        Ok(if first.contains('@') { String::new() } else { first.to_owned() })
    }
}
/// Owner addresses per account, lowercased.
fn owners(tx: &Transaction<'_>) -> Result<HashMap<String, BTreeSet<String>>> {
    let mut out: HashMap<String, BTreeSet<String>> = HashMap::new();
    for r in tx.prepare("SELECT id,endpoint FROM accounts")?.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?)))? {
        let (a, e) = r?;
        let set = out.entry(a).or_default();
        if let Some(e) = e {
            set.insert(e.trim().to_lowercase());
        }
    }
    if tx.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='send_as')", [], |r| r.get::<_, bool>(0))? {
        for r in tx.prepare("SELECT a,address FROM send_as")?.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))? {
            let (a, e) = r?;
            out.entry(a).or_default().insert(e.trim().to_lowercase());
        }
    }
    for r in tx.prepare("SELECT a,address FROM account_address WHERE confirmed")?.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))? {
        let (a, e) = r?;
        out.entry(a).or_default().insert(e.trim().to_lowercase());
    }
    Ok(out)
}
/// File recent dirty provider conversations (and any conversations with explicit split overrides)
/// newest first, inside the publishing transaction.
pub(crate) fn file_dirty(tx: &Transaction<'_>) -> Result<()> {
    let has_choice = tx.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='sender_choice')", [], |r| r.get::<_, bool>(0))?;
    let query = if has_choice {
        "SELECT k.a,k.id,c.category,c.title,ac.kind FROM projection_dirty k CROSS JOIN conversations c ON (c.a,c.id)=(k.a,k.id) JOIN accounts ac ON ac.id=k.a WHERE (ac.kind IN ('google','imap') AND (c.last_ms>=?1 OR EXISTS(SELECT 1 FROM sender_choice sc WHERE sc.a=k.a AND sc.choice IN ('important','feed','other')))) OR (ac.kind NOT IN ('google','imap') AND (EXISTS(SELECT 1 FROM sender_choice sc WHERE sc.a=k.a AND sc.choice IN ('important','feed','other')) OR EXISTS(SELECT 1 FROM filing f WHERE (f.a,f.id)=(k.a,k.id)))) ORDER BY c.last_ms DESC,k.a,k.id"
    } else {
        "SELECT k.a,k.id,c.category,c.title,ac.kind FROM projection_dirty k CROSS JOIN conversations c ON (c.a,c.id)=(k.a,k.id) JOIN accounts ac ON ac.id=k.a WHERE ac.kind IN ('google','imap') AND c.last_ms>=?1 ORDER BY c.last_ms DESC,k.a,k.id"
    };
    let keys = tx
        .prepare(query)?
        .query_map([crate::projection::inbox_cutoff(inbox_api::LocalClock::now().now_ms)], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?, r.get::<_, String>(4)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    if keys.is_empty() {
        return Ok(());
    }
    let own = owners(tx)?;
    let signals = tx.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='mail_signals')", [], |r| r.get::<_, bool>(0))?;
    let people = tx.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='correspondent')", [], |r| r.get::<_, bool>(0))?;
    let mut entries = tx.prepare("SELECT id,author,endpoint FROM entries WHERE a=?1 AND conversation=?2 ORDER BY date_ms DESC,id DESC LIMIT 256")?;
    let mut labels = tx.prepare("SELECT box FROM memberships WHERE a=?1 AND entry=?2 AND box LIKE '%:g:l:CATEGORY_%'")?;
    let mut write = tx.prepare("INSERT INTO filing VALUES(?1,?2,?3,?4) ON CONFLICT(a,id) DO UPDATE SET bundle=excluded.bundle,basis=excluded.basis WHERE bundle!=excluded.bundle OR basis!=excluded.basis")?;
    let mut clear = tx.prepare("DELETE FROM filing WHERE a=?1 AND id=?2")?;
    for (a, id, hint, subject, kind) in keys {
        let mine = own.get(&a);
        let is_mine = |e: &Option<String>| e.as_deref().is_some_and(|x| mine.is_some_and(|m| m.contains(&x.trim().to_lowercase())));
        let rows = entries
            .query_map(params![a, id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, Option<String>>(2)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let is_mine = |name: &str, e: &Option<String>| is_mine(e) && !crate::text::relayed(name);
        let mut ev = Evidence { hint, subject, messages: rows.len(), ..Evidence::default() };
        ev.yours = rows.iter().any(|(_, n, e)| is_mine(n, e));
        let others: BTreeSet<String> = rows.iter().filter(|(_, n, e)| !is_mine(n, e)).filter_map(|(_, _, e)| e.as_ref().map(|v| v.to_lowercase())).collect();
        ev.others = others.len();
        if let Some((entry, name, endpoint)) = rows.iter().find(|(_, n, e)| !is_mine(n, e)) {
            ev.sender = endpoint.clone();
            ev.sender_name = name.clone();
            for l in labels.query_map(params![a, entry], |r| r.get::<_, String>(0))? {
                let l = l?;
                if let Some(k) = l.rsplit("CATEGORY_").next() {
                    ev.labels.insert(k.to_ascii_lowercase());
                }
            }
            if signals {
                ev.signals = tx
                    .query_row("SELECT bits FROM mail_signals WHERE a=?1 AND entry=?2", params![a, entry], |r| r.get::<_, i64>(0))
                    .optional()?
                    .map(Signals::from_bits)
                    .unwrap_or_default();
            }
            if !ev.signals.known
                && let Some(reply) = tx.query_row("SELECT reply_to FROM compose_headers WHERE a=?1 AND entry=?2", params![a, entry], |r| r.get::<_, String>(0)).optional()?
            {
                ev.signals.reply_token = Signals::read([("Reply-To", reply.as_str())], None).reply_token;
            }
            if people && let Some(addr) = endpoint {
                ev.known = tx
                    .query_row("SELECT written FROM correspondent WHERE a=?1 AND address=?2", params![a, addr.trim().to_lowercase()], |r| r.get::<_, bool>(0))
                    .optional()?
                    .unwrap_or(false);
            }
        }
        let choice: Option<String> = if has_choice
            && let Some(addr) = ev.sender.as_deref()
        {
            tx.query_row(
                "SELECT choice FROM sender_choice WHERE a=?1 AND sender=?2 AND choice IN ('important','feed','other')",
                params![&a, addr.trim().to_ascii_lowercase()],
                |r| r.get(0),
            )
            .optional()?
        } else {
            None
        };
        let provider = matches!(kind.as_str(), "google" | "imap");
        if !provider {
            match choice.as_deref() {
                Some("important") => {
                    write.execute(params![a, id, "People", "you moved this sender to Important"])?;
                }
                Some("feed") if !ev.yours => {
                    write.execute(params![a, id, "Newsletters", "you moved this sender to Feed"])?;
                }
                Some("other") if !ev.yours => {
                    write.execute(params![a, id, "Notifications", "you moved this sender to Other"])?;
                }
                _ => {
                    clear.execute(params![a, id])?;
                }
            }
            continue;
        }
        let (bundle, why) = classify(&ev);
        // OpenCode's reading of a message is one more evidence, and may only move a conversation
        // between Important (People) and Other. Mail the person wrote in, or from someone they
        // have written to, keeps its place whatever the model said.
        let (bundle, why) = match crate::verdict::bundle(tx, &a, &id)? {
            Some((bundle, said)) if !ev.yours && !ev.known => (bundle, vec![said]),
            _ => (bundle, why.into_iter().map(str::to_owned).collect()),
        };
        // An explicit split choice from the person (or an accepted adaptive recommendation)
        // overrides automatic filing for that sender's mail.
        let (bundle, why) = match choice.as_deref() {
            Some("important") => ("People", vec!["you moved this sender to Important".to_owned()]),
            Some("feed") if !ev.yours => ("Newsletters", vec!["you moved this sender to Feed".to_owned()]),
            Some("other") if !ev.yours => {
                let target = if matches!(bundle, "People" | "Newsletters") { "Notifications" } else { bundle };
                (target, vec!["you moved this sender to Other".to_owned()])
            }
            _ => (bundle, why),
        };
        write.execute(params![a, id, bundle, why.join("; ")])?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::is_a_persons;

    #[test]
    fn an_accounts_name_is_a_persons_or_nobodys() {
        for (name, address) in [("Jonathan Ellis", "jellis@post.example"), ("jordan ellis", "jordan@post.example"), ("Jordan", "jordan@post.example"), ("Ellis, Jordan", "je@post.example"), ("Dr. Ana Ruiz", "ana@post.example"), ("Gregory House", "greg@post.example"), ("Mary-Jane", "mj@post.example"), ("Jean-Luc Moreau", "jean-luc@post.example"), ("J.R. Smith", "jr@post.example"), ("Tim Berg", "tim@post.example"), ("Newman Cole", "newman@post.example")] {
            assert!(is_a_persons(name, address), "{name}");
        }
        for (name, address) in [("jellis", "jellis@post.example"), ("Ellis Family", "ellis@post.example"), ("Familie Ellis", "ellis@post.example"), ("Tom & Ana", "ellis@post.example"), ("jellis87", "jellis87@post.example"), ("jellis@post.example", "jellis@post.example"), ("The Ellises", "ellis@post.example"), ("", "jellis@post.example"), ("jordan.ellis", "jordan.ellis@post.example"), ("Jordan.Ellis", "jordan.ellis@post.example"), ("jordan_ellis", "je@post.example"), ("Jordan-Ellis", "jordan-ellis@post.example"), ("Google", "jordan.ellis@gmail.example"), ("Google-2", "jordan@gmail.example"), ("Work", "jordan@work.example"), ("My Gmail", "jordan@gmail.example"), ("Outlook", "jordan@outlook.example"), ("Old mail", "jordan@old.example")] {
            assert!(!is_a_persons(name, address), "{name}");
        }
    }
}
