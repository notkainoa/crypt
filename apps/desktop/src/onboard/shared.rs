//! The welcome (Crypt's name, what it is, the address), and the page for every other provider: the
//! add account form's own steps. The first download has no page: the inbox opens with the newest
//! mail and its band says the rest.

use rune::El;
use rune_kit::Kit;

use super::kit::Field;
use super::{Act, Provider, View, kit, words};
use crate::app::App;

/// The welcome: the name, what Crypt is, the address, and the way in this build offers.
pub fn welcome(k: &Kit, v: &View) -> El {
    let line = match v.provider {
        Some(Provider::Gmail) => Some(words::GMAIL_SEEN.to_owned()),
        Some(Provider::Workspace) => Some(words::WORKSPACE_SEEN.to_owned()),
        Some(Provider::Outlook) if v.ms_ready => Some(words::OUTLOOK_SEEN.to_owned()),
        Some(Provider::Outlook) => Some(words::OUTLOOK_NOT_YET.to_owned()),
        Some(Provider::Microsoft365) => Some(words::WORK_SEEN.to_owned()),
        None => None,
    };
    // Continue's failure takes the line, in the danger colour, or its question about what looks like
    // a slip; otherwise it says whose mail it is.
    let typo = v.form.typo;
    let problem = typo.map(crate::words::did_you_mean).or_else(|| v.problem.clone());
    let help = kit::help_line(k, problem.clone().or(line), problem.is_some());
    let body = vec![
        kit::name(k, words::NAME),
        kit::lead(k, "onboard-what", words::WHAT),
        kit::para(k, "onboard-how", words::HOW),
        kit::gap(4.0),
        kit::field(k, Field::Address, &v.form.address, words::ADDRESS, false, Some(kit::field_logo(k, v)), None, v.looking, typo.map_or(Act::Continue, Act::FixDomain)),
        help,
    ];
    let outlook = v.provider == Some(Provider::Outlook);
    let foot = if let Some(d) = typo {
        vec![
            kit::primary(k, "onboard-fix-domain", &crate::words::use_domain(d), None, true, Act::FixDomain(d)),
            kit::links("onboard-typo-links", vec![kit::link(k, "onboard-address-right", crate::words::ADDRESS_IS_RIGHT, Act::AddressIsRight)]),
        ]
    } else if outlook && !v.ms_ready {
        vec![kit::primary(k, "onboard-continue", words::USE_ANOTHER, None, true, Act::UseAnother)]
    } else {
        let (label, lead, enabled) = if v.looking {
            (crate::words::CHECKING.to_owned(), None, false)
        } else if outlook && v.ms_ready {
            (words::continue_with("Microsoft"), Some(crate::parts::mark::sign_in_mark(true, 20.0)), true)
        } else {
            (words::CONTINUE.to_owned(), None, true)
        };
        let demo = (v.demo_offered && v.provider.is_none()).then(|| kit::link(k, "onboard-demo-link", words::DEMO, Act::DemoMail));
        let mut foot = vec![kit::primary(k, "onboard-continue", &label, lead, enabled, Act::Continue)];
        // Demo mail only where the build offers it, before an address of the person's own is
        // recognised (round 3, Ryan).
        foot.extend(demo.map(|d| kit::links("onboard-welcome-links", vec![d])));
        foot
    };
    kit::card(k, v, "welcome", body, foot)
}

/// Every other provider (iCloud, Fastmail, a server of the person's own): the add account form's
/// password step and its server settings, on this page. The form already does all of it.
pub fn other(k: &Kit, v: &View, room: f32) -> El {
    kit::card(k, v, "other", vec![crate::parts::accounts::form_on_page::<App>(k, v.accounts, room)], Vec::new())
}
