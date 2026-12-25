//! The worst realistic mail, on top of the demo's, to see what the layout does with it: long names
//! and names of one letter, no name and no subject, other scripts and directions, emoji, forty
//! people in To, sixty messages, long file names, money that needs its separators. Only in a
//! development build, and only with `INBOX_DEMO_WORST=1`. Made after everything else and with none
//! of its random draws, so the rest of the demo stays as it is. All senders are invented.

use std::sync::Arc;

use super::{body_text, files, mailboxes_for, preview, thread_flags};
use crate::model::{Account, Address, Body, Category, Message, MessageId, Thread, ThreadId};
use crate::time::{HOUR_MS, LocalClock, MINUTE_MS};

/// Whether this run asked for it.
pub(super) fn on() -> bool {
    cfg!(debug_assertions) && std::env::var_os("INBOX_DEMO_WORST").is_some_and(|v| v == "1")
}

struct Worst {
    account: &'static str,
    subject: &'static str,
    /// Name and address of each message's sender; one message each, the first the oldest.
    from: Vec<(&'static str, &'static str)>,
    text: &'static str,
    to: usize,
    cc: usize,
    files: Vec<(&'static str, u64)>,
    unread: bool,
    starred: bool,
}

fn one(account: &'static str, name: &'static str, address: &'static str, subject: &'static str, text: &'static str) -> Worst {
    Worst { account, subject, from: vec![(name, address)], text, to: 0, cc: 0, files: Vec::new(), unread: true, starred: false }
}

/// People to fill a To line with: every fifth is an address alone.
fn crowd(n: usize) -> Vec<Address> {
    const NAMES: [&str; 10] = [
        "Aleksandra Wiśniewska-Kowalczyk", "Jo", "Konstantin Oberhauser-Wettstein", "Đặng Thị Ngọc Hân", "", "王秀英",
        "Seán O'Brien-Ó Súilleabháin", "Christopher Alexander Montgomery III", "نور الهدى عبد الرحمن", "",
    ];
    (0..n)
        .map(|i| Address { name: NAMES[i % NAMES.len()].into(), email: format!("person.{:02}.of.the.very.long.list@northwind-industries-holdings.example", i + 1) })
        .collect()
}

fn mail() -> Vec<Worst> {
    let long_words = "Donaudampfschifffahrtsgesellschaftskapitänsmützenabzeichenverleihungsurkunde is one word, and so is https://example.com/workspaces/acme/projects/q3-launch/docs/9f8e7d6c5b4a4c3d8e2f1a0b9c8d7e6f?tab=comments&filter=unresolved&sort=newest&assignee=aleksandra.wisniewska-kowalczyk.\n\nBoth have to fit in whatever column this is read in, without pushing anything off the edge.\n\nAleksandra";
    let chain: Vec<(&str, &str)> = (0..62).map(|i| if i % 3 == 0 { ("Konstantin Oberhauser-Wettstein", "k.oberhauser-wettstein@northwind-industries-holdings.example") } else if i % 3 == 1 { ("Jo", "jo@b.example") } else { ("Aleksandra Wiśniewska-Kowalczyk", "aleksandra@wisniewska.example") }).collect();
    vec![
        one("work", "Aleksandra Wiśniewska-Kowalczyk (Platform Infrastructure, Northwind Industries Holdings)", "bartholomew.fitzgerald@northwind-industries-holdings.example", "Benachrichtigungseinstellungen: Rückfrage zur Vertragsverlängerung und zu den Zahlungsbedingungen für das kommende Geschäftsjahr", long_words),
        one("personal", "J", "a@b.example", "?", "ok"),
        one("personal", "", "first.last+billing-notifications@sub.department.region.example", "", "There is no subject and no name on this one, only an address."),
        one("family", "نور الهدى عبد الرحمن", "nour@example.example", "موعد الاجتماع يوم الخميس الساعة 14:30 (قاعة B)", "مرحبا،\n\nهل يناسبك يوم الخميس الساعة 14:30 في قاعة B؟ أرسلت الملف Q3-report.pdf أيضًا.\n\nشكرا، نور"),
        one("work", "王秀英", "xiuying.wang@example.example", "关于第三季度预算的确认：请在星期五下午五点之前回复", "你好，\n\n请确认附件中的第三季度预算。如果没有问题，请在星期五下午五点之前回复。\n\n王秀英"),
        one("personal", "Đặng Thị Ngọc Hân", "han@example.example", "Ứng dụng đã được cập nhật: ỗ ậ ễ ỡ ữ", "Chào bạn,\n\nỨng dụng đã được cập nhật. Bạn xem giúp mình nhé.\n\nHân"),
        one("personal", "👩🏽‍💻 Priya 🦊", "fox@example.example", "🎉🎉🎉 It's happening!!! 🚀🚀🚀 👨‍👩‍👧‍👦 save the date 📅", "🎉🎉🎉\n\nSave the date! 👨‍👩‍👧‍👦\n\n🦊"),
        one("work", "<script>alert(1)</script> & \"Sons\"", "ops@example.example", "**bold** &amp; <b>not bold</b> \\n Line two", "Everything here is plain text: <b>this too</b>, &amp; this."),
        Worst { to: 40, cc: 14, files: vec![
            ("Q3 Board Deck — FINAL (revised) v12 [approved by legal].pdf", 48_213),
            ("IMG_20250914_183022_HDR_portrait_edited_edited_edited_final_2.HEIC", 12_902),
            ("a.txt", 1),
            ("Donaudampfschifffahrtsgesellschaftskapitänsmützenabzeichen.xlsx", 1_204_233),
        ], starred: true, ..one("work", "Christopher Alexander Montgomery III", "c.a.montgomery.iii@northwind-industries-holdings.example", "All hands: forty people in To, fourteen in Cc", "Hello all,\n\nThe total is $12,345,678.90, up 142% on 1,284 units.\n\nChristopher") },
        Worst { from: chain, starred: true, ..one("work", "", "", "Re: Re: Fwd: Re: WG: AW: Re: the thread that never ends", "Agreed. One more thing before we close this: can everyone confirm by tomorrow?\n\nThanks") },
    ]
}

/// The worst mail as conversations, the newest in the demo, numbered on from the rest.
pub(super) fn threads(clock: &LocalClock, accounts: &[Account], owner: &str, next_id: &mut dyn FnMut() -> ThreadId) -> Vec<Thread> {
    let mut out = Vec::new();
    for (n, w) in mail().into_iter().enumerate() {
        let Some(account) = accounts.iter().find(|a| a.id.as_str() == w.account) else { continue };
        let id = next_id();
        let me = Address { name: owner.into(), email: account.address.clone() };
        let newest = clock.now_ms - (n as i64 + 1) * MINUTE_MS;
        let count = w.from.len();
        let messages: Vec<Message> = w
            .from
            .iter()
            .enumerate()
            .map(|(i, (name, email))| {
                let body = Body::Plain(w.text.into());
                let text = body_text(&body);
                let mut to = vec![me.clone()];
                to.extend(crowd(w.to));
                Message {
                    id: MessageId::new(format!("{id}-m{i}")),
                    from: Address { name: (*name).into(), email: (*email).into() },
                    to,
                    cc: crowd(w.cc),
                    date_ms: newest - (count - 1 - i) as i64 * HOUR_MS,
                    preview: preview(&text),
                    text,
                    body,
                    quoted: None,
                    attachments: files(&id, i, w.files.iter().map(|(n, kb)| ((*n).to_owned(), *kb))),
                    invite: None,
                }
            })
            .collect();
        let (has_attachments, has_invite, last_ms) = thread_flags(&messages);
        out.push(Thread {
            id,
            account: account.id.clone(),
            subject: w.subject.into(),
            mailboxes: mailboxes_for(account, None, &[]),
            category: Category::People,
            team: false,
            unread: w.unread,
            starred: w.starred,
            last_ms,
            has_attachments,
            has_invite,
            messages: Arc::from(messages),
            rev: 0,
        });
    }
    out
}
