//! Gmail and Google Workspace's pages: why an app password, making it at Google and pasting it,
//! the 2-Step Verification page and a Workspace admin; and the person's own Google client (round
//! 3): its steps in Google Cloud and the browser's wait. Crypt carries no Google client of its own.
//!
//! These are the real pages now: a view of the add account form (`View`: the fields are the form's
//! own), and the form's own actions behind every press (`Act`, `App::onboard_act`).
use rune::El;
use rune_kit::Kit;

use super::kit::{Field, Tone};
use super::{Act, Check, Provider, View, kit, words};

/// Why an app password, and what making one needs.
pub fn why(k: &Kit, v: &View) -> El {
    let workspace = v.provider == Some(Provider::Workspace);
    let body = vec![
        kit::address_line(k, v, true),
        kit::title(k, "onboard-why-title", if workspace { words::WORKSPACE_WHY_TITLE } else { words::GMAIL_WHY_TITLE }),
        kit::lead(k, "onboard-why-lead", words::WHY_LEAD),
        kit::para(k, "onboard-why-body", words::WHY_BODY),
        kit::status(k, "onboard-why-needs", Tone::Waiting, if workspace { words::WORKSPACE_NEEDS } else { words::GMAIL_NEEDS }, None),
    ];
    let foot = vec![
        kit::primary(k, "onboard-make-one", words::MAKE_ONE, None, true, Act::MakeOne),
        kit::secondary(k, "onboard-own-choice", words::OWN_CHOICE, Act::OwnClient),
    ];
    kit::card(k, v, "gmail-why", body, foot)
}

/// Making the app password at Google and pasting it here, with the check.
pub fn make(k: &Kit, v: &View) -> El {
    let trailing = match v.check {
        Check::Empty => None,
        Check::Partial(n) if n > 16 => Some(kit::field_end(k, "onboard-code-count", &format!("{n} characters"))),
        Check::Partial(n) => Some(kit::field_end(k, "onboard-code-count", &words::of_sixteen(n))),
        Check::Ready | Check::Checking | Check::Accepted | Check::Refused => Some(kit::field_end(k, "onboard-code-count", words::SIXTEEN)),
    };
    let under = match v.check {
        Check::Refused => Some((words::REFUSED_LINE.to_owned(), true)),
        Check::Partial(n) if n > 16 => Some((words::TOO_LONG.to_owned(), true)),
        _ => Some(match &v.problem {
            Some(problem) => (problem.clone(), true),
            None => (words::PASTE_HINT.to_owned(), false),
        }),
    };
    let disabled = v.check == Check::Checking || v.check == Check::Accepted;
    let (label, press) = match v.check {
        Check::Empty | Check::Partial(_) | Check::Refused => (words::CONNECT, kit::Press::Ready(false)),
        Check::Ready => (words::CONNECT, kit::Press::Ready(!v.busy)),
        Check::Checking => (words::CONNECTING, kit::Press::Busy(Some(v.o.fill))),
        Check::Accepted => (words::CONNECTED, kit::Press::Done),
    };
    let body = vec![
        kit::address_line(k, v, true),
        kit::title(k, "onboard-make-title", words::MAKE_TITLE),
        kit::steps_from_link(k, "onboard-make-steps", words::MAKE_LINK, Act::Open(inbox_api::GOOGLE_APP_PASSWORDS), &words::MAKE_REST),
        kit::field(k, Field::Code, &v.form.password, words::PASTE, true, trailing, under, disabled, Act::Connect),
    ];
    let foot = vec![
        kit::progress_button(k, "onboard-connect", label, press, Act::Connect),
        kit::help_row(k, "onboard-make-help", v.o.help_open, vec![kit::link(k, "onboard-help-unavailable", words::HELP_UNAVAILABLE, Act::Unavailable), kit::quiet(k, "onboard-help-why", words::HELP_WHY, Act::Back)]),
    ];
    kit::card(k, v, "gmail-make", body, foot)
}

/// Google said app passwords aren't available: 2-Step Verification first.
pub fn unavailable(k: &Kit, v: &View) -> El {
    let body = vec![
        kit::address_line(k, v, true),
        kit::title(k, "onboard-two-step-title", words::TWO_STEP_TITLE),
        kit::lead(k, "onboard-two-step", words::TWO_STEP),
        kit::para(k, "onboard-already-on", words::ALREADY_ON),
    ];
    let foot = vec![
        kit::primary(k, "onboard-open-two-step", words::OPEN_TWO_STEP, None, true, Act::Open(words::TWO_STEP_URL)),
        kit::links("onboard-unavailable-links", vec![kit::quiet(k, "onboard-back", words::BACK, Act::Back)]),
    ];
    kit::card(k, v, "gmail-unavailable", body, foot)
}

/// A Workspace address: its admin decides.
pub fn workspace_admin(k: &Kit, v: &View) -> El {
    let body = vec![
        kit::address_line(k, v, true),
        kit::title(k, "onboard-admin-title", words::ADMIN_TITLE),
        kit::lead(k, "onboard-admin", words::ADMIN),
        kit::para(k, "onboard-admin-ask", words::ADMIN_ASK),
    ];
    let mut links = vec![kit::quiet(k, "onboard-back", words::BACK, Act::Back)];
    if v.demo_offered {
        links.push(kit::link(k, "onboard-demo-link", words::DEMO, Act::DemoMail));
    }
    let foot = vec![
        kit::primary(k, "onboard-use-another", words::USE_ANOTHER, None, true, Act::UseAnother),
        kit::links("onboard-admin-links", links),
    ];
    kit::card(k, v, "workspace-admin", body, foot)
}

/// The person's own Google client: the steps in Google Cloud and its downloaded file.
pub fn own_client(k: &Kit, v: &View) -> El {
    let body = vec![
        kit::address_line(k, v, true),
        kit::title(k, "onboard-own-title", words::OWN_TITLE),
        kit::lead(k, "onboard-own-lead", words::OWN_LEAD),
        kit::link_steps(k, "onboard-own-steps", &words::OWN_STEPS, words::OWN_LAST),
        kit::drop_zone(k, "onboard-own-drop", v.client.as_deref()),
        kit::help_line(k, v.problem.clone(), true),
        kit::para(k, "onboard-own-note", words::OWN_NOTE),
    ];
    let (label, lead) = if v.busy {
        (crate::words::CHECKING.to_owned(), None)
    } else {
        (words::continue_with("Google"), Some(crate::parts::mark::sign_in_mark(false, 20.0)))
    };
    let foot = vec![
        kit::primary(k, "onboard-own-sign-in", &label, lead, v.client.is_some() && !v.busy, Act::SignIn),
        kit::links("onboard-own-links", vec![kit::quiet(k, "onboard-back", words::BACK, Act::Back)]),
    ];
    kit::card(k, v, "own-client", body, foot)
}

/// Google's sign-in with the person's own client, in the browser.
pub fn own_browser(k: &Kit, v: &View) -> El {
    let (body, foot) = if v.paste {
        (
            vec![
                kit::address_line(k, v, false),
                kit::title(k, "onboard-paste-title", words::PASTE_TITLE),
                kit::lead(k, "onboard-paste", crate::words::PASTE_LINE),
                kit::field(k, Field::Redirect, &v.form.redirect, words::PASTE_FIELD, false, None, None, false, Act::SubmitRedirect),
            ],
            vec![
                kit::primary(k, "onboard-submit-redirect", words::CONTINUE, None, !v.form.redirect.text.trim().is_empty(), Act::SubmitRedirect),
                kit::links("onboard-browser-links", vec![kit::quiet(k, "onboard-cancel", words::CANCEL, Act::Cancel)]),
            ],
        )
    } else {
        (
            vec![
                kit::address_line(k, v, false),
                kit::title(k, "onboard-browser-title", words::BROWSER_TITLE),
                kit::lead(k, "onboard-browser", words::OWN_BROWSER),
            ],
            vec![kit::links(
                "onboard-browser-links",
                vec![kit::quiet(k, "onboard-open-again", words::OPEN_AGAIN, Act::OpenAgain), kit::quiet(k, "onboard-cancel", words::CANCEL, Act::Cancel)],
            )],
        )
    };
    kit::card(k, v, "own-browser", body, foot)
}
