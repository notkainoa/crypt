//! Cohesive multi-thread RAG & Aplos AI showcase clusters appended to the synthetic demo mailbox.
//! Uses stable `aplos-*` thread IDs so existing `t0001..t0259` IDs and PRNG draws stay untouched.
use std::sync::Arc;

use inbox_core::LocalClock;
use inbox_core::model::{
    Account, Address, Attachment, Body, Category, MailboxId, Message, MessageId, Quoted, Thread,
    ThreadId,
};

const MINUTE_MS: i64 = 60_000;
const HOUR_MS: i64 = 60 * MINUTE_MS;
const DAY_MS: i64 = 24 * HOUR_MS;

fn addr(name: &str, email: &str) -> Address {
    Address { name: name.into(), email: email.into() }
}

fn preview(text: &str) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    match flat.char_indices().nth(220) {
        Some((i, _)) => flat[..i].to_owned(),
        None => flat,
    }
}

fn body_text(body: &Body) -> String {
    match body {
        Body::Plain(t) => t.clone(),
        Body::Html(html) => strip_html(html),
    }
}

fn strip_html(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut in_tag = false;
    let mut in_script = false;
    let bytes = html.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if !in_script && html[i..].starts_with("<script") {
            in_script = true;
        }
        if in_script {
            if html[i..].starts_with("</script>") {
                in_script = false;
                i += 9;
            } else {
                i += 1;
            }
            continue;
        }
        let ch = html[i..].chars().next().unwrap_or(' ');
        match ch {
            '<' => {
                in_tag = true;
                out.push(' ');
            }
            '>' => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
        i += ch.len_utf8();
    }
    out.replace("&amp;", "&")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn msg(
    id: &str,
    from: Address,
    to: Vec<Address>,
    cc: Vec<Address>,
    date_ms: i64,
    body: Body,
    quoted: Option<Quoted>,
    attachments: Vec<Attachment>,
) -> Message {
    let text = body_text(&body);
    Message {
        id: MessageId::new(id),
        from,
        to,
        cc,
        date_ms,
        preview: preview(&text),
        text,
        body,
        quoted,
        attachments,
        invite: None,
    }
}

fn mboxes(account: &Account, labels: &[&str]) -> Vec<MailboxId> {
    let a = account.id.as_str();
    let mut out = vec![MailboxId::new(format!("{a}:inbox"))];
    if account.filing == inbox_core::model::Filing::Labels {
        out.extend(labels.iter().map(|l| MailboxId::new(format!("{a}:{l}"))));
    }
    out
}

/// Builds 10 cohesive showcase threads spanning 3 interconnected RAG clusters:
/// 1. Tokyo Engineering Summit (flight + hotel awaiting check-in reply + meetup cold intro)
/// 2. Q3 Cloud & AI Budget + Stratus/Groq Spend (budget sign-off + unpaid invoice + credit wait + paid receipt)
/// 3. Home Espresso Kettle Order & Shipping Tracker (order receipt + Parcelpath delivery)
/// 4. Studio Outbound SOW (waiting on client countersignature)
pub(crate) fn threads(clock: &LocalClock, accounts: &[Account]) -> Vec<Thread> {
    let find = |id: &str| accounts.iter().find(|a| a.id.as_str() == id);
    let (Some(personal), Some(work), Some(studio)) = (find("personal"), find("work"), find("studio"))
    else {
        return Vec::new();
    };
    let now = clock.now_ms;
    let me_personal = addr(&personal.owner_name, &personal.address);
    let me_work = addr(&work.owner_name, &work.address);
    let me_studio = addr(&studio.owner_name, &studio.address);

    let mut out = Vec::with_capacity(10);

    // -----------------------------------------------------------------------------------------
    // Cluster A — Tokyo Engineering Summit (Flight + Hotel Waiting On + Meetup New Person)
    // -----------------------------------------------------------------------------------------

    // A1: ANA Flight NH 107 SFO -> HND (Updates / travel brief)
    {
        let flight_ld = r#"{"@context":"http://schema.org","@type":"FlightReservation","reservationNumber":"K9M4TX","underName":{"@type":"Person","name":"Jordan Ellis"},"reservationFor":{"@type":"Flight","flightNumber":"107","airline":{"@type":"Airline","name":"ANA","iataCode":"NH"},"departureAirport":{"@type":"Airport","name":"San Francisco","iataCode":"SFO"},"departureTime":"2027-01-11T12:20:00-08:00","arrivalAirport":{"@type":"Airport","name":"Tokyo Haneda","iataCode":"HND"},"arrivalTime":"2027-01-12T16:45:00+09:00"}}"#;
        let html = format!(
            r#"<script type="application/ld+json">{flight_ld}</script><div style="background:#ffffff;padding:28px 20px;font-family:-apple-system,Helvetica,Arial,sans-serif;color:#1f1f1f">
<table role="presentation" width="100%" style="max-width:520px;margin:0 auto">
<tr><td style="font-size:22px;font-weight:700;color:#111111">Your Tokyo flight is confirmed</td></tr>
<tr><td style="font-size:14px;color:#555555;padding:6px 0 18px">Confirmation K9M4TX · Fare paid $1,480.00</td></tr>
<tr><td style="font-size:16px;font-weight:600">ANA NH 107 · San Francisco (SFO) to Tokyo Haneda (HND)</td></tr>
<tr><td style="font-size:15px;color:#333333;padding-top:6px">Departs January 11, 2027 at 12:20 PM PST · Lands January 12 at 4:45 PM JST (Terminal 3)</td></tr>
<tr><td style="font-size:14px;color:#555555;padding-top:8px">Seat 14A (Economy Plus) · Nonstop Boeing 777-300ER</td></tr>
<tr><td style="padding-top:18px"><a href="https://fly-ana.example/manage/K9M4TX">Manage booking K9M4TX</a></td></tr>
</table></div>"#
        );
        let m0 = msg(
            "aplos-tokyo-flight-m0",
            addr("ANA Reservations", "reservations@fly-ana.example"),
            vec![me_personal.clone()],
            vec![],
            now - 90 * MINUTE_MS,
            Body::Html(html),
            None,
            vec![],
        );
        out.push(Thread {
            id: ThreadId::new("aplos-tokyo-flight"),
            account: personal.id.clone(),
            subject: "ANA flight NH 107 to Tokyo Haneda — Confirmation K9M4TX".into(),
            last_ms: m0.date_ms,
            messages: Arc::from(vec![m0]),
            mailboxes: mboxes(personal, &["travel"]),
            category: Category::Notifications,
            team: false,
            unread: true,
            starred: false,
            has_attachments: false,
            has_invite: false,
            rev: 0,
        });
    }

    // A2: Hotel Aoyama Tokyo — Waiting on (Jordan sent last message 49h ago)
    {
        let hotel = addr("Hotel Aoyama Tokyo", "reservations@hotelaoyama.example");
        let m0_text = "Dear Jordan Ellis,\n\nYour reservation #HT-88210 at Hotel Aoyama Tokyo (3-12-8 Minami-Aoyama, Minato-ku) is confirmed for 4 nights: January 12 to January 16, 2027.\n\nTotal room charge: ¥168,000 ($1,120.00). Standard check-in starts at 3:00 PM JST.\n\nWarm regards,\nHotel Aoyama Concierge";
        let m0 = msg(
            "aplos-tokyo-hotel-m0",
            hotel.clone(),
            vec![me_personal.clone()],
            vec![],
            now - 72 * HOUR_MS,
            Body::Plain(m0_text.into()),
            None,
            vec![],
        );
        let m1_text = "Hi Hotel Aoyama team,\n\nMy ANA flight NH 107 lands at Haneda at 4:45 PM JST on Jan 12, so I expect to reach the hotel around 5:30 PM JST. Could you confirm late afternoon check-in for booking #HT-88210 and note a quiet courtyard-facing room if available?\n\nThanks,\nJordan";
        let m1 = msg(
            "aplos-tokyo-hotel-m1",
            me_personal.clone(),
            vec![hotel],
            vec![],
            now - 49 * HOUR_MS,
            Body::Plain(m1_text.into()),
            Some(Quoted { attribution: "Hotel Aoyama Tokyo wrote:".into(), text: m0_text.into() }),
            vec![],
        );
        out.push(Thread {
            id: ThreadId::new("aplos-tokyo-hotel"),
            account: personal.id.clone(),
            subject: "Re: Hotel Aoyama Tokyo — Booking #HT-88210 (Jan 12–16)".into(),
            last_ms: m1.date_ms,
            messages: Arc::from(vec![m0, m1]),
            mailboxes: mboxes(personal, &["travel"]),
            category: Category::People,
            team: false,
            unread: false,
            starred: true,
            has_attachments: false,
            has_invite: false,
            rev: 0,
        });
    }

    // A3: Akira Mori @ Tokyo Rust Meetup — New people (first-time personal cold intro)
    {
        let m0 = msg(
            "aplos-tokyo-meetup-m0",
            addr("Akira Mori", "akira.mori@kissa-labs.example"),
            vec![me_work.clone()],
            vec![],
            now - 4 * HOUR_MS,
            Body::Plain(
                "Hi Jordan,\n\nKenji Takahashi mentioned you are flying into Tokyo on Jan 12 for the summit. I co-organize the Tokyo Rust Meetup (~45 systems engineers in Roppongi) and loved your write-up on local-first SQLite sync.\n\nWould you be up for a casual 20-minute talk on Wednesday, Jan 14 at 7:00 PM JST? No formal slides needed — a live walkthrough would be fantastic.\n\nBest,\nAkira Mori\nKissa Labs"
                    .into(),
            ),
            None,
            vec![],
        );
        out.push(Thread {
            id: ThreadId::new("aplos-tokyo-meetup"),
            account: work.id.clone(),
            subject: "Tokyo Rust Meetup talk on Jan 14? (via Kenji)".into(),
            last_ms: m0.date_ms,
            messages: Arc::from(vec![m0]),
            mailboxes: mboxes(work, &[]),
            category: Category::People,
            team: false,
            unread: true,
            starred: false,
            has_attachments: false,
            has_invite: false,
            rev: 0,
        });
    }

    // -----------------------------------------------------------------------------------------
    // Cluster B — Q3 Cloud & AI Budget + Stratus/Groq Spend
    // -----------------------------------------------------------------------------------------

    // B1: Q3 Cloud & AI Budget Review (Needs you, due today, downloadable CSV)
    {
        let david = addr("David Park", "david@fieldnote.example");
        let priya = addr("Priya Raman", "priya@fieldnote.example");
        let m0_text = "Hi Jordan & Priya,\n\nFinance finished validating AI triage unit economics: at p95 inbox volume we stay under $1.35/user/mo on Groq Cloud. Option B caps total monthly cloud + AI spend at $4,800/mo and sets Pro pricing at $18/mo.";
        let m1_text = "Thanks David — $1.35/user/mo leaves comfortable margin at $18/mo. Let's drop the legacy Starter tier and lock Option B once we confirm Stratus Cloud's $600 credit.";
        let m2_text = "Agreed. Attached Q3-Cloud-Budget-v3.csv with the Stratus ($2,820 net), Groq ($850 cap), Databench ($750), and Linear ($380) breakdown totaling $4,800/mo.\n\nJordan, can you give final sign-off on Option B by 5:00 PM today before we lock tomorrow's board deck?";
        let m0 = msg(
            "aplos-q3-budget-m0",
            david.clone(),
            vec![me_work.clone(), priya.clone()],
            vec![],
            now - 18 * HOUR_MS,
            Body::Plain(m0_text.into()),
            None,
            vec![],
        );
        let m1 = msg(
            "aplos-q3-budget-m1",
            me_work.clone(),
            vec![david.clone(), priya.clone()],
            vec![],
            now - 5 * HOUR_MS,
            Body::Plain(m1_text.into()),
            Some(Quoted { attribution: "David Park wrote:".into(), text: m0_text.into() }),
            vec![],
        );
        let m2 = msg(
            "aplos-q3-budget-m2",
            priya,
            vec![me_work.clone(), david],
            vec![],
            now - 25 * MINUTE_MS,
            Body::Plain(m2_text.into()),
            Some(Quoted { attribution: "Jordan Ellis wrote:".into(), text: m1_text.into() }),
            vec![Attachment {
                id: "aplos-q3-budget-m2-a0".into(),
                name: "Q3-Cloud-Budget-v3.csv".into(),
                size: 420,
            }],
        );
        out.push(Thread {
            id: ThreadId::new("aplos-q3-budget"),
            account: work.id.clone(),
            subject: "Q3 Cloud & AI Budget — Option B sign-off needed by 5 PM".into(),
            last_ms: m2.date_ms,
            messages: Arc::from(vec![m0, m1, m2]),
            mailboxes: mboxes(work, &[]),
            category: Category::People,
            team: true,
            unread: true,
            starred: true,
            has_attachments: true,
            has_invite: false,
            rev: 0,
        });
    }

    // B2: Stratus Cloud unpaid invoice #INV-2026-0941 ($3,420.00 due in 3 days — Needs you!)
    {
        let due_label = clock.long_date(now + 3 * DAY_MS);
        let text = format!(
            "Hi Jordan,\n\nInvoice #INV-2026-0941 from Stratus Cloud is ready for payment.\n\nProduction Kubernetes Nodes: $2,480.00\nS3 Replica & Snapshot Storage: $940.00\nAmount due: $3,420.00\nDue date: {due_label}\n\nPay online via ACH or corporate card: https://pay.stratuscloud.example/inv/2026-0941\n\nPDF invoice attached.\nStratus Cloud Billing"
        );
        let m0 = msg(
            "aplos-stratus-invoice-m0",
            addr("Stratus Cloud Billing", "billing@stratuscloud.example"),
            vec![me_work.clone()],
            vec![],
            now - 140 * MINUTE_MS,
            Body::Plain(text),
            None,
            vec![Attachment {
                id: "aplos-stratus-invoice-m0-a0".into(),
                name: "INV-2026-0941.pdf".into(),
                size: 1024,
            }],
        );
        out.push(Thread {
            id: ThreadId::new("aplos-stratus-invoice"),
            account: work.id.clone(),
            subject: "Unpaid invoice #INV-2026-0941 from Stratus Cloud ($3,420.00)".into(),
            last_ms: m0.date_ms,
            messages: Arc::from(vec![m0]),
            mailboxes: mboxes(work, &[]),
            category: Category::Receipts,
            team: false,
            unread: true,
            starred: false,
            has_attachments: true,
            has_invite: false,
            rev: 0,
        });
    }

    // B3: Waiting on Elena Vance for $600 Stratus committed-use credit (sent 74h ago)
    {
        let elena = addr("Elena Vance", "elena@stratuscloud.example");
        let m0_text = "Hi Jordan,\n\nConfirming Fieldnote qualified for the Q4 committed-use tier ($600.00 monthly credit). Let me know which invoice you want it applied against first.\n\nBest,\nElena";
        let m1_text = "Thanks Elena! Could you apply the $600.00 committed-use credit to December invoice #INV-2026-0941 and send a revised PDF showing $2,820.00 net due? We want to settle it before the 3-day deadline.\n\nJordan";
        let m0 = msg(
            "aplos-vendor-credits-m0",
            elena.clone(),
            vec![me_work.clone()],
            vec![],
            now - 96 * HOUR_MS,
            Body::Plain(m0_text.into()),
            None,
            vec![],
        );
        let m1 = msg(
            "aplos-vendor-credits-m1",
            me_work.clone(),
            vec![elena],
            vec![],
            now - 74 * HOUR_MS,
            Body::Plain(m1_text.into()),
            Some(Quoted { attribution: "Elena Vance wrote:".into(), text: m0_text.into() }),
            vec![],
        );
        out.push(Thread {
            id: ThreadId::new("aplos-vendor-credits"),
            account: work.id.clone(),
            subject: "Re: Stratus Cloud $600 committed-use credit for #INV-2026-0941".into(),
            last_ms: m1.date_ms,
            messages: Arc::from(vec![m0, m1]),
            mailboxes: mboxes(work, &[]),
            category: Category::People,
            team: false,
            unread: false,
            starred: false,
            has_attachments: false,
            has_invite: false,
            rev: 0,
        });
    }

    // B4: Groq Cloud paid Stripe receipt #2941-8803 ($412.50 — Receipts & Records)
    {
        let html = r#"<div style="background:#ffffff;padding:24px 20px;font-family:-apple-system,Helvetica,Arial,sans-serif;color:#1f1f1f">
<table role="presentation" width="100%" style="max-width:500px;margin:0 auto">
<tr><td style="font-size:20px;font-weight:700">Receipt from Groq Cloud</td></tr>
<tr><td style="font-size:14px;color:#555555;padding:6px 0 16px">Receipt #2941-8803 · Paid on Visa ••4821</td></tr>
<tr><td style="font-size:15px">Inference API Usage (185M triage tokens): <strong>$412.50</strong></td></tr>
<tr><td style="font-size:14px;color:#555555;padding-top:10px">Amount paid: $412.50 · Balance due: $0.00</td></tr>
</table></div>"#;
        let m0 = msg(
            "aplos-groq-receipt-m0",
            addr("Groq Cloud", "receipts@groqcloud.example"),
            vec![me_work],
            vec![],
            now - 18 * HOUR_MS,
            Body::Html(html.into()),
            None,
            vec![Attachment {
                id: "aplos-groq-receipt-m0-a0".into(),
                name: "Receipt-2941-8803.pdf".into(),
                size: 980,
            }],
        );
        out.push(Thread {
            id: ThreadId::new("aplos-groq-receipt"),
            account: work.id.clone(),
            subject: "Your Groq Cloud receipt #2941-8803 ($412.50)".into(),
            last_ms: m0.date_ms,
            messages: Arc::from(vec![m0]),
            mailboxes: mboxes(work, &[]),
            category: Category::Receipts,
            team: false,
            unread: false,
            starred: false,
            has_attachments: true,
            has_invite: false,
            rev: 0,
        });
    }

    // -----------------------------------------------------------------------------------------
    // Cluster C — Home Espresso Kettle Order & Shipping Tracker
    // -----------------------------------------------------------------------------------------

    // C1: Harbor Coffee & Gear order receipt #HC-40918 ($219.00 — Receipts & Records)
    {
        let html = r#"<div style="background:#ffffff;padding:24px 20px;font-family:-apple-system,Helvetica,Arial,sans-serif;color:#1f1f1f">
<table role="presentation" width="100%" style="max-width:500px;margin:0 auto">
<tr><td style="font-size:20px;font-weight:700">Order #HC-40918 confirmed</td></tr>
<tr><td style="font-size:14px;color:#555555;padding:6px 0 14px">Harbor Coffee &amp; Gear · Shipping to 14 Alder Row, Apt 3B</td></tr>
<tr><td style="font-size:15px">Fellow Stagg EKG Pro Studio Kettle — $195.00<br>Ethiopia Worka Sakaro (250g) — $24.00</td></tr>
<tr><td style="font-size:15px;font-weight:700;padding-top:12px">Total paid: $219.00</td></tr>
</table></div>"#;
        let m0 = msg(
            "aplos-espresso-receipt-m0",
            addr("Harbor Coffee & Gear", "receipts@harborcoffee.example"),
            vec![me_personal.clone()],
            vec![],
            now - 36 * HOUR_MS,
            Body::Html(html.into()),
            None,
            vec![],
        );
        out.push(Thread {
            id: ThreadId::new("aplos-espresso-receipt"),
            account: personal.id.clone(),
            subject: "Harbor Coffee & Gear order #HC-40918 confirmed ($219.00)".into(),
            last_ms: m0.date_ms,
            messages: Arc::from(vec![m0]),
            mailboxes: mboxes(personal, &["home"]),
            category: Category::Receipts,
            team: false,
            unread: false,
            starred: false,
            has_attachments: false,
            has_invite: false,
            rev: 0,
        });
    }

    // C2: Parcelpath delivery tracker PP84920173 (Out for delivery today 1:00-3:00 PM — Updates)
    {
        let m0 = msg(
            "aplos-espresso-delivery-m0",
            addr("Parcelpath", "updates@parcelpath.example"),
            vec![me_personal],
            vec![],
            now - 35 * MINUTE_MS,
            Body::Plain(
                "Your parcel from Harbor Coffee & Gear (Order #HC-40918, Fellow Stagg EKG Pro Kettle) is out for delivery today between 1:00 PM and 3:00 PM.\n\nLeft Northfield depot at 7:42 AM.\nTracking number: PP84920173\nTrack live: https://parcelpath.example/track/PP84920173\n\nParcelpath"
                    .into(),
            ),
            None,
            vec![],
        );
        out.push(Thread {
            id: ThreadId::new("aplos-espresso-delivery"),
            account: personal.id.clone(),
            subject: "Out for delivery today 1:00–3:00 PM: Harbor Coffee & Gear".into(),
            last_ms: m0.date_ms,
            messages: Arc::from(vec![m0]),
            mailboxes: mboxes(personal, &["home"]),
            category: Category::Deliveries,
            team: false,
            unread: true,
            starred: false,
            has_attachments: false,
            has_invite: false,
            rev: 0,
        });
    }

    // -----------------------------------------------------------------------------------------
    // Cluster D — Studio Outbound SOW (Waiting on Theo Brandt, 5 days ago)
    // -----------------------------------------------------------------------------------------
    {
        let theo = addr("Theo Brandt", "theo@brandtcycles.example");
        let m0_text = "Hi Jordan,\n\nSounds great — happy with the £2,800 scope and February 10 launch target. Please send over the SOW so I can countersign and wire the £1,400 deposit.\n\nTheo";
        let m1_text = "Hi Theo,\n\nAttached is Brandt-Cycles-SOW.pdf covering the website redesign and repair-booking integration (£2,800 total, £1,400 deposit). Reply with your signed copy whenever you're ready and I'll kick off wireframes.\n\nBest,\nJordan";
        let m0 = msg(
            "aplos-sow-brandt-m0",
            theo.clone(),
            vec![me_studio.clone()],
            vec![],
            now - 130 * HOUR_MS,
            Body::Plain(m0_text.into()),
            None,
            vec![],
        );
        let m1 = msg(
            "aplos-sow-brandt-m1",
            me_studio,
            vec![theo],
            vec![],
            now - 120 * HOUR_MS,
            Body::Plain(m1_text.into()),
            Some(Quoted { attribution: "Theo Brandt wrote:".into(), text: m0_text.into() }),
            vec![Attachment {
                id: "aplos-sow-brandt-m1-a0".into(),
                name: "Brandt-Cycles-SOW.pdf".into(),
                size: 1024,
            }],
        );
        out.push(Thread {
            id: ThreadId::new("aplos-sow-brandt"),
            account: studio.id.clone(),
            subject: "Re: Brandt Cycles SOW — £2,800 website & booking".into(),
            last_ms: m1.date_ms,
            messages: Arc::from(vec![m0, m1]),
            mailboxes: mboxes(studio, &["clients"]),
            category: Category::People,
            team: false,
            unread: false,
            starred: false,
            has_attachments: true,
            has_invite: false,
            rev: 0,
        });
    }

    out
}
