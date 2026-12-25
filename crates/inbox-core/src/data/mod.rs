//! The synthetic mailbox: five accounts, people writing to each other and the machine-sent mail
//! people actually get. Content and order are fixed by the seed; dates are offsets from "now",
//! so Today always has mail in it.

mod automated;
mod cards;
mod conversations;
mod directory;
mod html;
mod worst;

use std::collections::HashMap;
use std::sync::Arc;

use crate::html_text::html_to_text;
use crate::model::{Account, AccountId, Address, Attachment, Body, Category, Filing, Invite, MailData, Message, MessageId, Quoted, Thread, ThreadId};
use crate::random::Random;
use crate::time::{HOUR_MS, LocalClock, MINUTE_MS};

/// The seed the standard mailbox is generated from.
pub const SEED: u32 = 20_261_125;

fn preview(text: &str) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    match flat.char_indices().nth(220) {
        Some((i, _)) => flat[..i].to_owned(),
        None => flat,
    }
}

fn body_text(body: &Body) -> String {
    match body {
        Body::Plain(text) => text.clone(),
        Body::Html(html) => html_to_text(html),
    }
}

fn domain(email: &str) -> &str {
    email.split_once('@').map_or(email, |(_, d)| d)
}

fn mailboxes_for(account: &Account, folder: Option<&str>, labels: &[&str]) -> Vec<crate::model::MailboxId> {
    let id = account.id.as_str();
    if account.filing == Filing::Folders {
        return vec![directory::mailbox_id(id, folder.unwrap_or("inbox"))];
    }
    let mut ids = if folder == Some("archive") { Vec::new() } else { vec![directory::mailbox_id(id, "inbox")] };
    ids.extend(labels.iter().map(|l| directory::mailbox_id(id, l)));
    ids
}

fn files(thread: &ThreadId, index: usize, list: impl IntoIterator<Item = (String, u64)>) -> Vec<Attachment> {
    list.into_iter()
        .enumerate()
        .map(|(i, (name, kb))| Attachment { id: format!("{thread}-m{index}-a{i}"), name, size: kb * 1024 })
        .collect()
}

fn thread_flags(messages: &[Message]) -> (bool, bool, i64) {
    let attachments = messages.iter().any(|m| !m.attachments.is_empty());
    let invite = messages.iter().any(|m| m.invite.is_some());
    (attachments, invite, messages.last().map_or(0, |m| m.date_ms))
}

/// Builds the mailbox. `scale` multiplies the machine-sent mail (1 is the standard mailbox of
/// about 250 conversations; 20 gives several thousand, to check long lists stay smooth).
pub fn generate(clock: LocalClock, seed: u32, scale: usize) -> MailData {
    let mut rnd = Random::new(seed);
    let accounts = directory::accounts();
    let by_id: HashMap<&str, &Account> = accounts.iter().map(|a| (a.id.as_str(), a)).collect();
    let mut threads = Vec::new();
    let mut counter = 0usize;
    let mut next_id = || {
        counter += 1;
        ThreadId::new(format!("t{counter:04}"))
    };

    for script in conversations::SCRIPTS.iter().filter(|s| !s.late) {
        let Some(account) = by_id.get(script.account) else { continue };
        let id = next_id();
        threads.push(script_thread(script, account, id, &clock, &mut rnd));
    }

    // Ages are drawn per category and handed out in generation order, so a sender that repeats
    // (weekly promotions, daily digests) is spread over time. A larger mailbox reaches further back.
    let autos = automated::automated(&mut rnd, &clock, scale);
    let span = 1440.0 * scale as f64;
    let mut ages: HashMap<Category, Vec<f64>> = HashMap::new();
    for auto in &autos {
        let age = (span * rnd.next().powf(1.6)).max(0.15);
        ages.entry(auto.category).or_default().push(age);
    }
    for list in ages.values_mut() {
        list.sort_by(f64::total_cmp);
    }
    let mut taken: HashMap<Category, usize> = HashMap::new();

    for auto in autos {
        let Some(account) = by_id.get(auto.account) else { continue };
        let id = next_id();
        let n = taken.entry(auto.category).or_default();
        let age_hours = ages.get(&auto.category).and_then(|l| l.get(*n)).copied().unwrap_or(1.0);
        *n += 1;
        let me = Address { name: directory::OWNER.into(), email: account.address.clone() };
        let mut t = clock.now_ms - (age_hours * HOUR_MS as f64) as i64;
        let mut dates = vec![0i64; auto.messages.len()];
        for date in dates.iter_mut().rev() {
            *date = t;
            t -= (rnd.int(1, 12) as f64 * 0.5 * HOUR_MS as f64) as i64;
        }
        let messages: Vec<Message> = auto
            .messages
            .into_iter()
            .enumerate()
            .map(|(i, m)| {
                let text = body_text(&m.body);
                Message {
                    id: MessageId::new(format!("{id}-m{i}")),
                    from: m.from,
                    to: vec![me.clone()],
                    cc: Vec::new(),
                    date_ms: dates[i],
                    preview: preview(&text),
                    text,
                    body: m.body,
                    quoted: None,
                    attachments: files(&id, i, m.files),
                    invite: None,
                }
            })
            .collect();
        let unread_chance = if age_hours < 24.0 {
            0.75
        } else if age_hours < 72.0 {
            0.5
        } else if age_hours < 168.0 {
            0.3
        } else {
            0.06
        };
        let mut folder = auto.folder;
        if folder.is_none() || folder == Some("inbox") {
            let archive_chance = if age_hours > 336.0 {
                0.55
            } else if age_hours > 72.0 {
                0.2
            } else {
                0.04
            };
            if rnd.chance(archive_chance) {
                folder = Some("archive");
            }
        }
        let labels: Vec<&str> = if account.id.as_str() == "studio" && auto.category == Category::Receipts {
            vec!["invoices"]
        } else if account.filing == Filing::Labels && auto.category == Category::Receipts && rnd.chance(0.5) {
            vec!["money"]
        } else {
            auto.labels
        };
        let (has_attachments, has_invite, last_ms) = thread_flags(&messages);
        let unread = rnd.chance(unread_chance);
        let starred = rnd.chance(0.03);
        threads.push(Thread {
            id,
            account: account.id.clone(),
            subject: auto.subject,
            mailboxes: mailboxes_for(account, folder, &labels),
            category: auto.category,
            team: false,
            unread,
            starred,
            last_ms,
            has_attachments,
            has_invite,
            messages: Arc::from(messages),
            rev: 0,
        });
    }

    threads.extend(cards::threads(&clock, &accounts, directory::OWNER, &mut next_id));
    // Conversations added after the rest (with their own gaps, nothing drawn from the seed), so
    // every earlier conversation keeps its id, its dates and its place.
    for script in conversations::SCRIPTS.iter().filter(|s| s.late) {
        let Some(account) = by_id.get(script.account) else { continue };
        let id = next_id();
        threads.push(script_thread(script, account, id, &clock, &mut rnd));
    }
    if worst::on() {
        threads.extend(worst::threads(&clock, &accounts, directory::OWNER, &mut next_id));
    }
    threads.sort_by_key(|t| std::cmp::Reverse(t.last_ms));
    MailData { accounts, mailboxes: directory::mailboxes(), threads, owner: directory::OWNER.into() }
}

/// One scripted conversation as a thread: its messages dated back from `script.at` (by its own
/// gaps, else drawn from the seed), each quoting the one before.
fn script_thread(script: &conversations::Script, account: &Account, id: ThreadId, clock: &LocalClock, rnd: &mut Random) -> Thread {
    let me = Address { name: directory::OWNER.into(), email: account.address.clone() };
    let resolve = |p: &str| if p == "me" { me.clone() } else { directory::person(p) };
    let mut everyone: Vec<&str> = Vec::new();
    for m in script.msgs {
        for p in std::iter::once(&m.from).chain(m.to.unwrap_or(&[]).iter()) {
            if !everyone.contains(p) {
                everyone.push(p);
            }
        }
    }
    if !everyone.contains(&"me") {
        everyone.push("me");
    }

    let mut dates = vec![0i64; script.msgs.len()];
    let mut t = clock.now_ms - (script.at * HOUR_MS as f64) as i64;
    for (n, date) in dates.iter_mut().rev().enumerate() {
        *date = t;
        let hours = match script.gaps {
            // The gap before this message, counted from the newest back: nothing drawn.
            Some(gaps) => gaps.len().checked_sub(n + 1).and_then(|i| gaps.get(i)).copied().unwrap_or(1.0),
            None if script.at > 48.0 => rnd.int(2, 30) as f64,
            None => rnd.int(1, 6) as f64 * 0.35,
        };
        t -= (hours * HOUR_MS as f64) as i64;
    }

    let messages: Vec<Message> = script
        .msgs
        .iter()
        .enumerate()
        .map(|(i, m)| {
            let to: Vec<Address> = match m.to {
                Some(list) => list.iter().filter(|p| **p != m.from).map(|p| resolve(p)).collect(),
                None => everyone.iter().filter(|p| **p != m.from).map(|p| resolve(p)).collect(),
            };
            let body = match m.html {
                Some(html) => Body::Html(html.into()),
                None => Body::Plain(m.text.into()),
            };
            let text = body_text(&body);
            let quoted = (i > 0).then(|| {
                let prev = &script.msgs[i - 1];
                let prev_text = prev.html.map_or_else(|| prev.text.to_owned(), html_to_text);
                Quoted { attribution: format!("On {}, {} wrote:", clock.day_month(dates[i - 1]), resolve(prev.from).first_name()), text: prev_text }
            });
            let mut attachments = files(&id, i, m.files.iter().map(|(n, kb)| ((*n).to_owned(), *kb)));
            let invite = m.invite.map(|seed| {
                let start = clock.at(seed.in_days, seed.hour, seed.minute);
                attachments.push(Attachment { id: format!("{id}-m{i}-ics"), name: "invite.ics".into(), size: 2048 });
                Invite { title: seed.title.into(), start_ms: start, end_ms: start + seed.minutes * MINUTE_MS, location: seed.location.into() }
            });
            Message {
                id: MessageId::new(format!("{id}-m{i}")),
                from: resolve(m.from),
                to,
                cc: m.cc.iter().map(|p| resolve(p)).collect(),
                date_ms: dates[i],
                preview: preview(&text),
                text,
                body,
                quoted,
                attachments,
                invite,
            }
        })
        .collect();

    let own = domain(&account.address);
    let team = messages.iter().any(|m| m.from.email != me.email && domain(&m.from.email) == own);
    let (has_attachments, has_invite, last_ms) = thread_flags(&messages);
    Thread {
        id,
        account: account.id.clone(),
        subject: script.subject.into(),
        mailboxes: mailboxes_for(account, script.folder, script.labels),
        category: Category::People,
        team,
        unread: script.unread,
        starred: script.starred,
        last_ms,
        has_attachments,
        has_invite,
        messages: Arc::from(messages),
        rev: 0,
    }
}

/// The account a conversation belongs to.
pub fn account_of<'a>(data: &'a MailData, id: &AccountId) -> Option<&'a Account> {
    data.accounts.iter().find(|a| &a.id == id)
}
