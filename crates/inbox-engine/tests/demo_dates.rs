//! The demo's deadlines against the dates its own mail gives, whenever it was made and sorted.
use inbox_source::{self as s, Source as _};
use inbox_store::{Demo, Store};

/// Takes a body's bytes and keeps none: its text comes back in the receipt.
struct Nowhere;
impl s::PartSink for Nowhere {
    fn write<'a>(&'a mut self, _: &'a [u8]) -> s::Call<'a, ()> {
        Box::pin(async { Ok(()) })
    }
}

/// The invoice's due date as its mail writes it, and as its label has it (that date's UTC
/// midnight), in a demo made at `made_ms` and sorted at `sorted_ms`.
async fn dates(name: &str, made_ms: i64, offset_s: i32, sorted_ms: i64) -> (String, i64) {
    let dir = std::env::temp_dir().join(format!("inbox-demo-dates-{name}-{}", std::process::id()));
    // A run that died left its folder behind, and Windows gives its number again.
    let _left = std::fs::remove_dir_all(&dir);
    let mut store = Store::create(&dir, Some(&Demo { seed: 42, epoch_ms: made_ms, offset_s, scale: 1 }), true).expect("create");
    store.init_credentials().expect("credentials");
    store.init_google().expect("google");
    store.init_outbox().expect("outbox");
    store.init_submissions().expect("submissions");
    store.init_attachments().expect("attachments");
    store.init_search().expect("search");
    store.enable_projection(offset_s).expect("projection");
    let mut written = None;
    for source in source_synthetic::accounts(42, made_ms, offset_s, 1) {
        let d = source.discover().await.expect("discover");
        store.register(&d).expect("register");
        loop {
            let progress = store.progress(&d.account, &d.stream).expect("progress");
            let page = source.pull(s::PullRequest { stream: d.stream.clone(), progress, page_size: 64, new_only: false }).await.expect("pull");
            if store.ingest(&d.account, &d.stream, page).expect("ingest") {
                break;
            }
        }
        let entry = "aplos-stratus-invoice-m0".to_owned();
        let body = s::PartRequest { part: format!("{entry}/body"), entry, max_bytes: 1 << 20 };
        if let Ok(receipt) = source.hydrate(body, &mut Nowhere).await {
            written = receipt.readable_text.as_deref().and_then(|t| t.lines().find_map(|l| l.trim().strip_prefix("Due date: "))).map(str::to_owned);
        }
    }
    store.seed_demo_triage(sorted_ms).expect("sort");
    let due = store.thread_triage("work", "aplos-stratus-invoice").expect("read").expect("sorted").row.due_date_ms.expect("a deadline");
    drop(store);
    let _ = std::fs::remove_dir_all(&dir);
    (written.expect("a due date in the mail"), due)
}

#[tokio::test]
async fn a_demo_deadline_is_the_date_its_mail_gives() {
    const MINUTE: i64 = 60_000;
    const DAY: i64 = 1440 * MINUTE;
    let pacific = -8 * 3600;
    // Midnight in California as Thursday, December 24, 2026 begins.
    let midnight = 1_798_099_200_000i64;
    // That Saturday, as a date alone is kept.
    let the_26th = 20_813 * DAY;
    for (name, made, offset, sorted, want) in [
        ("evening", midnight - 240 * MINUTE, pacific, midnight - 240 * MINUTE, the_26th),
        // Made before midnight and sorted after it, and sorted again days later.
        ("across", midnight - 5 * MINUTE, pacific, midnight + 5 * MINUTE, the_26th),
        ("later", midnight - 5 * MINUTE, pacific, midnight + 3 * DAY, the_26th),
        ("after", midnight + 5 * MINUTE, pacific, midnight + 5 * MINUTE, the_26th + DAY),
        ("tokyo", midnight + 5 * MINUTE, 9 * 3600, midnight + 5 * MINUTE, the_26th + DAY),
    ] {
        let (written, due) = dates(name, made, offset, sorted).await;
        assert_eq!(due, want, "{name}");
        assert_eq!(inbox_api::LocalClock::new(0, 0).long_date(due), written, "{name}: the label and the mail");
    }
}
