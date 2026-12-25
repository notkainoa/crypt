//! A busy month of machine-sent mail for the demo mailbox, to see the lists that fold, skim and
//! clean up at a real mailbox's size (`INBOX_DEMO_LOUD=3000`, development builds only): one shop
//! that never stops, a company on many addresses, services that write as people, newsletters read
//! and unread, and a long tail of senders who wrote once. Every name, address and amount is made up.
use std::sync::Arc;

use inbox_core::LocalClock;
use inbox_core::model::{Account, Address, Body, Category, MailboxId, Message, MessageId, Thread, ThreadId};

const MINUTE_MS: i64 = 60_000;
const DAY_MS: i64 = 24 * 60 * MINUTE_MS;

struct Sender {
    names: &'static [&'static str],
    addresses: &'static [&'static str],
    category: Category,
    /// Its share of the mailbox, in thousandths.
    share: usize,
    /// One in this many is unread.
    unread: usize,
    mail: &'static [(&'static str, &'static str)],
}

const SENDERS: &[Sender] = &[
    Sender {
        names: &["Marlow & Finch"],
        addresses: &["offers@marlowfinch.example"],
        category: Category::Promotions,
        share: 160,
        unread: 1,
        mail: &[
            ("Last chance: 30% off knitwear", "Ends at midnight. Free delivery over $35."),
            ("New in: the winter edit", "Forty pieces for colder days, in the shops and online now."),
            ("You could win a $500 voucher", "Enter before Sunday. No purchase needed."),
        ],
    },
    Sender {
        names: &["Parcelpath Orders", "Parcelpath Shipping", "Parcelpath", "Parcelpath Returns"],
        addresses: &["orders@parcelpath.example", "ship@mail.parcelpath.example", "updates@parcelpath.example", "returns@parcelpath.example"],
        category: Category::Deliveries,
        share: 70,
        unread: 5,
        mail: &[
            ("Order #48{n} confirmed", "Thanks for your order. Order total: $64.20. We'll write again when it ships."),
            ("Your parcel is out for delivery", "Order #48{n} is out for delivery today between 1 PM and 5 PM."),
            ("Delivered: order #48{n}", "Your parcel was delivered at 2:14 PM and left with a neighbor."),
            ("Your refund is on its way", "We've refunded $18.50 to your card ending 4417. The original charge was $64.20."),
        ],
    },
    Sender {
        names: &["Forgeline", "Dana Whitlock", "Sam Ortega", "Ines Falk", "forgeline-bot[bot]"],
        addresses: &["notifications@forgeline.example"],
        category: Category::Notifications,
        share: 150,
        unread: 3,
        mail: &[
            ("[tidepool/sync] Fix flaky clock test (#1{n})", "Merged #1{n} into main."),
            ("[tidepool/web] Bump image decoder (PR #2{n})", "All checks have passed. 1 approval."),
            ("[tidepool/sync] Build failed on main", "Job test-linux failed after 3m 12s."),
        ],
    },
    Sender {
        names: &["Kestrel Bank"],
        addresses: &["alerts@kestrelbank.example", "statements@kestrelbank.example"],
        category: Category::Receipts,
        share: 45,
        unread: 4,
        mail: &[
            ("Autopay: we received your payment", "Your payment of $120.00 was received on December 3. Thank you."),
            ("Your statement is ready", "Your November statement is ready to view. Nothing is due right now."),
            ("You paid Harbor Coffee $6.40", "Card ending 4417. Amount: $6.40."),
        ],
    },
    Sender {
        names: &["Lumen Energy"],
        addresses: &["billing@lumenenergy.example"],
        category: Category::Receipts,
        share: 8,
        unread: 3,
        mail: &[("Your bill has been paid", "We collected $84.20 by autopay on December 12. No action needed."), ("Payment received", "Thank you. Amount paid: $84.20.")],
    },
    Sender {
        names: &["Ferrous Weekly"],
        addresses: &["news@ferrousweekly.example"],
        category: Category::Newsletters,
        share: 14,
        unread: 2,
        mail: &[("Ferrous Weekly {n}: borrowed time", "This week: arenas without tears, a faster hash map, and three jobs."), ("Ferrous Weekly {n}: smaller binaries", "Panic paths, link-time tricks and a reader's 2 MB web server.")],
    },
    Sender {
        names: &["The Harbor Times"],
        addresses: &["morning@harbortimes.example", "evening@news.harbortimes.example"],
        category: Category::Newsletters,
        share: 45,
        unread: 1,
        mail: &[("Morning briefing", "Ferries resume, the market moves indoors, and rain by four."), ("Evening edition", "What the council decided, and the best soup within a walk.")],
    },
    Sender {
        names: &["Slow Boats"],
        addresses: &["slowboats@substack.com"],
        category: Category::Newsletters,
        share: 8,
        unread: 9,
        mail: &[("Letter {n}: the long way to Oban", "We left on the ebb with a borrowed anchor and too much bread.")],
    },
    Sender {
        names: &["Tide Notes"],
        addresses: &["tidenotes@substack.com"],
        category: Category::Newsletters,
        share: 5,
        unread: 2,
        mail: &[("Tide Notes {n}", "Spring tides, a stranded buoy and one very patient heron.")],
    },
    Sender {
        names: &["Murmur"],
        addresses: &["notify@murmur.example"],
        category: Category::Social,
        share: 60,
        unread: 2,
        mail: &[("Maya and 3 others liked your photo", "See what else is new this week."), ("You have 4 new followers", "People you may know are on Murmur.")],
    },
    Sender {
        names: &["Cloudberry Storage and Extremely Long Product Name Incorporated"],
        addresses: &["no-reply@cloudberry-storage-and-extremely-long-product-name.example"],
        category: Category::Notifications,
        share: 10,
        unread: 2,
        mail: &[("Your weekly storage summary with a subject line that goes on for rather longer than anyone could reasonably want it to", "You've used 41.2 GB of 200 GB."), ("New sign-in from Chrome on Windows", "We noticed a new sign-in to your account. If this was you, there's nothing to do.")],
    },
    Sender {
        names: &["株式会社さくら通信"],
        addresses: &["info@sakura-tsushin.example"],
        category: Category::Receipts,
        share: 5,
        unread: 2,
        mail: &[("ご利用料金のお知らせ", "今月のご請求額は¥4,980です。"), ("お支払い完了のお知らせ", "¥4,980のお支払いが完了しました。")],
    },
];

const ONCE: &[(&str, Category, &str, &str)] = &[
    ("Oakrow Dental", Category::Notifications, "We've updated our opening hours", "From January we open at 8 AM on weekdays."),
    ("Pinecone Books", Category::Receipts, "Your receipt from Pinecone Books", "Order total: $27.98. Paid with card ending 4417."),
    ("Hollow Creek Rentals", Category::Receipts, "Receipt for your rental", "Amount paid: $212.00."),
    ("Fern & Vale", Category::Promotions, "A little something for the garden", "Bulbs are half price until Friday."),
    ("Bluebell Travel", Category::Notifications, "Changes to our privacy policy", "We've updated how we describe cookies. Nothing else changes."),
];

/// `count` conversations over the last 30 days in the `personal` and `work` inboxes.
pub(crate) fn threads(clock: &LocalClock, accounts: &[Account], count: usize) -> Vec<Thread> {
    let homes: Vec<&Account> = ["personal", "work"].iter().filter_map(|id| accounts.iter().find(|a| a.id.as_str() == *id)).collect();
    if homes.is_empty() {
        return Vec::new();
    }
    // A fixed small generator: the same mailbox every time.
    let mut seed = 0x9e37_79b9_u64;
    let mut draw = move |n: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % n.max(1) as u64) as usize
    };
    let mut out = Vec::with_capacity(count);
    for n in 0..count {
        let mut at = draw(1000);
        let picked = SENDERS.iter().find(|s| {
            let here = at < s.share;
            at = at.saturating_sub(s.share);
            here
        });
        let (name, email, category, subject, text, unread) = match picked {
            Some(s) => {
                let a = draw(s.addresses.len());
                // A company's addresses each have their own name; a service's one address has many.
                let name = if s.addresses.len() == s.names.len() { s.names[a] } else { s.names[draw(s.names.len())] };
                let (subject, text) = s.mail[draw(s.mail.len())];
                let number = format!("{:02}", n % 100);
                (name.to_owned(), s.addresses[a].to_owned(), s.category, subject.replace("{n}", &number), text.replace("{n}", &number), draw(s.unread) == 0)
            }
            None => {
                let (name, category, subject, text) = ONCE[draw(ONCE.len())];
                (format!("{name} {n}"), format!("hello@{}{n}.example", name.to_lowercase().replace([' ', '&', '\''], "")), category, subject.to_owned(), text.to_owned(), draw(3) == 0)
            }
        };
        let account = homes[usize::from(draw(4) == 0) % homes.len()];
        // Denser towards today, as an inbox is.
        let age = (draw(10_000) as i64 * draw(10_000) as i64) * (29 * DAY_MS / 100_000_000) + 5 * MINUTE_MS;
        let id = format!("loud-{n:05}");
        let date_ms = clock.now_ms - age;
        out.push(Thread {
            id: ThreadId::new(id.clone()),
            account: account.id.clone(),
            subject,
            last_ms: date_ms,
            messages: Arc::from(vec![Message {
                id: MessageId::new(format!("{id}-m0")),
                from: Address { name, email },
                to: vec![Address { name: account.owner_name.clone(), email: account.address.clone() }],
                cc: vec![],
                date_ms,
                preview: text.clone(),
                text: text.clone(),
                body: Body::Plain(text),
                quoted: None,
                attachments: vec![],
                invite: None,
            }]),
            mailboxes: vec![MailboxId::new(format!("{}:inbox", account.id.as_str()))],
            category,
            team: false,
            unread,
            starred: draw(400) == 0,
            has_attachments: false,
            has_invite: false,
            rev: 0,
        });
    }
    out
}
