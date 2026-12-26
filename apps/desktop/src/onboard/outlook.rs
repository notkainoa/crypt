//! Outlook.com's pages (personal accounts: Outlook.com, Hotmail, Live), and the work and school
//! page: the browser's wait, why Microsoft's sign-in, IMAP off, and what a work or school address needs.

use rune::El;
use rune_kit::Kit;

use super::kit::Field;
use super::{Act, View, kit, words};

/// Microsoft's sign-in, waiting in the browser.
pub fn browser(k: &Kit, v: &View) -> El {
    // A browser that can't hand the sign-in back: the person pastes the address it ended on.
    if v.paste {
        let body = vec![
            kit::address_line(k, v, false),
            kit::title(k, "onboard-paste-title", words::PASTE_TITLE),
            kit::lead(k, "onboard-paste", crate::words::PASTE_LINE),
            kit::field(k, Field::Redirect, &v.form.redirect, words::PASTE_FIELD, false, None, None, false, Act::SubmitRedirect),
        ];
        let foot = vec![
            kit::primary(k, "onboard-submit-redirect", words::CONTINUE, None, !v.form.redirect.text.trim().is_empty(), Act::SubmitRedirect),
            kit::links("onboard-browser-links", vec![kit::quiet(k, "onboard-cancel", words::CANCEL, Act::Cancel)]),
        ];
        return kit::card(k, v, "ms-browser", body, foot);
    }
    let body = vec![
        kit::address_line(k, v, false),
        kit::title(k, "onboard-browser-title", words::BROWSER_TITLE),
        kit::lead(k, "onboard-browser", words::BROWSER_MICROSOFT),
    ];
    let foot = vec![kit::links(
        "onboard-browser-links",
        vec![kit::quiet(k, "onboard-open-again", words::OPEN_AGAIN, Act::OpenAgain), kit::quiet(k, "onboard-cancel", words::CANCEL, Act::Cancel)],
    )];
    kit::card(k, v, "ms-browser", body, foot)
}

/// Outlook.com: Microsoft's sign-in, as what the person does in the browser.
pub fn why(k: &Kit, v: &View) -> El {
    let body = vec![
        kit::address_line(k, v, true),
        kit::title(k, "onboard-ms-title", words::MS_TITLE),
        kit::lead(k, "onboard-ms-opens", words::MS_OPENS),
        kit::steps(k, "onboard-ms-steps", &words::MS_DO),
        kit::help_line(k, v.problem.clone(), true),
    ];
    let foot = vec![kit::primary(k, "onboard-sign-in", &words::continue_with("Microsoft"), Some(crate::parts::mark::sign_in_mark(true, 20.0)), !v.busy, Act::SignIn)];
    kit::card(k, v, "ms-why", body, foot)
}

/// Outlook.com refused the connection: IMAP is off in its settings.
pub fn imap_off(k: &Kit, v: &View) -> El {
    let body = vec![
        kit::address_line(k, v, true),
        kit::title(k, "onboard-imap-title", words::IMAP_TITLE),
        kit::lead(k, "onboard-imap-why", words::IMAP_WHY),
        kit::steps(k, "onboard-imap-steps", &words::IMAP_STEPS),
    ];
    let foot = vec![
        kit::primary(k, "onboard-try-again", words::TRY_AGAIN, None, true, Act::TryAgain),
        kit::links("onboard-imap-links", vec![kit::link(k, "onboard-open-outlook", words::OPEN_OUTLOOK, Act::Open(words::OUTLOOK_URL))]),
    ];
    kit::card(k, v, "outlook-imap", body, foot)
}

/// A work or school (Microsoft 365) address: this build adds personal Microsoft accounts only.
pub fn work_later(k: &Kit, v: &View) -> El {
    let body = vec![
        kit::address_line(k, v, true),
        kit::title(k, "onboard-later-title", words::WORK_LATER_TITLE),
        kit::lead(k, "onboard-later", words::WORK_LATER),
        kit::para(k, "onboard-later-other", words::work_later_other(v.ms_ready)),
    ];
    let foot = vec![kit::primary(k, "onboard-use-another", words::USE_ANOTHER, None, true, Act::UseAnother)];
    kit::card(k, v, "work-later", body, foot)
}
