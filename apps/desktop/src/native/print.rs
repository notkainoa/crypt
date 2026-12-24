//! File › Print…: the open conversation, as the reader shows it, on light paper. Each message the
//! reader shows in full prints with its header (subject, From, To, Cc, Date); each folded one
//! prints as one line. A formatted (HTML) message is the HTML agent's export: sanitised, its
//! remote pictures blocked unless the person showed them for that message (its own policy, so
//! the permission never leaks to another message). Plain messages and folded lines flow together
//! in a page of the app's own that fetches nothing. `inbox_mac::print` lays the pages out in an
//! offscreen web view with JavaScript off and hands them to the system's print panel.
//!
//! Print… (the menu, ⌘P, the command menu) is the reader's `Event::Print`, which first waits for
//! the messages' text and formatted bodies; its `Effect::Print` comes here, and falls back to the
//! reader's page in the browser (`crate::print`) where there's no print panel (headless, other
//! systems).

use std::path::PathBuf;
use std::time::Duration;

use inbox_mac::print::{Printing, Step};
use rune::Tx;

use crate::app::App;

/// Starts printing the open conversation with the system's panel; false where that isn't
/// possible here (headless, another system), for the browser page instead.
pub(super) fn start(s: &mut App) -> bool {
    if s.native.headless {
        return false;
    }
    if s.native.printing.is_some() {
        return true;
    }
    let Some((title, docs)) = documents(s) else { return true };
    // A debug build's way to check printing without the panel (a locked console can't show
    // one): INBOX_TEST_PRINT=/a/folder writes each job there as print-1.pdf, print-2.pdf, …
    static JOBS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let to = if cfg!(debug_assertions) {
        inbox_api::lab_var_os!("INBOX_TEST_PRINT").map(|d| PathBuf::from(d).join(format!("print-{}.pdf", JOBS.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1)))
    } else {
        None
    };
    let parts = docs.len();
    let Some(p) = Printing::start(docs, &title, to) else { return false };
    s.native.printing = Some(p);
    // The menu's items follow whether a job is under way (Print All is off while one prints):
    // built again now, and when it ends.
    s.native.menu = super::menu::Bar::default();
    if std::env::var_os("INBOX_METRICS").is_some() {
        eprintln!("inbox: printing {parts} part(s)");
    }
    true
}

/// Whether a print job is under way.
pub(super) fn busy(s: &App) -> bool {
    s.native.printing.is_some()
}

/// Moves a print job on (from the poll).
pub(super) fn tend(s: &mut App, tx: &mut Tx) {
    let Some(p) = s.native.printing.as_mut() else { return };
    match p.step() {
        Step::Working => tx.wake_after(Duration::from_millis(40)),
        Step::Done => {
            s.native.printing = None;
            s.native.menu = super::menu::Bar::default();
            if std::env::var_os("INBOX_METRICS").is_some() {
                eprintln!("inbox: printing done");
            }
        }
        Step::Failed(why) => {
            s.native.printing = None;
            s.native.menu = super::menu::Bar::default();
            inbox_mac::alert("Aplos Mail couldn't print this conversation.", &why);
        }
    }
}

/// The conversation's title and its documents, in order: the reader's print page's style and
/// header for every message (`crate::print`), the subject once at the top of the first.
fn documents(s: &App) -> Option<(String, Vec<String>)> {
    let page = s.mail.reader().page.as_ref()?;
    let title = crate::words::subject(&page.title);
    // One policy for every document, plain or formatted: nothing loads. Pictures the person
    // showed for a message are set into its document from the copies already downloaded
    // (Html::export_printable), so no other message's choice can open the page to the network.
    let csp = crate::print::CSP_BASE;
    let mut docs = Vec::new();
    let mut flow = format!("<h1 class=\"subject\">{}</h1>{}", crate::print::esc(&title), crate::print::scope(page, s.mail.printing_all()));
    for (i, m) in page.messages.iter().enumerate() {
        if !s.mail.prints_in_full(page, i) {
            flow.push_str(&crate::print::folded(&s.mail, m));
            continue;
        }
        let id = &m.header.id;
        let section = |inner: &str| format!("<section class=\"msg\">{}{inner}{}</section>", crate::print::head(&s.mail, m), crate::print::files(m));
        if s.mail.html_body(id).is_some()
            && !s.mail.is_plain(id)
            && let Some(doc) = s.html.export_printable(&s.mail, id)
        {
            let (body, styles) = crate::print::split_doc(&doc);
            flow.push_str(&section(&format!("{body}{}", crate::print::pictures_note(&s.html, &s.mail, id))));
            docs.push(crate::print::document(&title, &std::mem::take(&mut flow), &styles, csp, ""));
        } else {
            flow.push_str(&section(&crate::print::plain_body(m)));
        }
    }
    if !flow.is_empty() {
        docs.push(crate::print::document(&title, &flow, "", csp, ""));
    }
    (!docs.is_empty()).then_some((title, docs))
}
