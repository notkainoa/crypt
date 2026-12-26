//! The stage as named scenes (`inbox --scene setup-sort`), on the demo mailbox. All but
//! `setup-connected` are rehearsals, live rather than still: the clock runs, and the download and the AI's answer are played (`Setup::rehearsal`),
//! so a capture can be taken at any moment (`--at`) and driven (`--script`). No key goes
//! anywhere and no provider is asked.

use inbox_api::AiProviderId;
use inbox_core::PresetId;
use rune::TextEdit;

use super::{Act, Brain, OFFERED, Open, Setup};
use crate::app::App;
use crate::mail::Event;
use crate::onboard::{Intro, Provider, Stage};

type Scene = (&'static str, fn(&mut App));

/// The rehearsed mailbox: as many as this, here after so long.
const ALL: usize = 18_342;
const TAKES: f64 = 46.0;

/// The download `secs` in, as `view::download` says it: quick at first.
pub(super) fn played(secs: f64) -> (usize, Option<usize>, bool) {
    let f = ((secs - 0.6) / TAKES).clamp(0.0, 1.0);
    let here = (ALL as f64 * (1.0 - (1.0 - f).powf(1.6))) as usize;
    (here, (here > 0 && f < 1.0).then_some(ALL), f < 1.0)
}

/// The demo's few conversations as if they were that mailbox's.
pub(super) fn many(total: usize) -> usize {
    total * 97
}

fn put(s: &mut App, act: Act) -> &mut Setup {
    s.step(Event::SetPreset(PresetId::Column));
    s.step(Event::DismissNotice);
    let o = &mut s.onboard;
    o.shown = true;
    o.scene = true;
    o.intro = Intro::Done;
    let x = o.setup.insert(Setup::new(0.0));
    x.rehearse(0.0);
    x.act = act;
    x
}

pub const SCENES: &[Scene] = &[
    // The app password was just taken: the first run goes on into the setup by itself, with nothing
    // played. The download and the counts are the engine's own.
    ("setup-connected", |s| {
        s.step(Event::SetPreset(PresetId::Column));
        s.step(Event::DismissNotice);
        let o = &mut s.onboard;
        o.shown = true;
        o.intro = Intro::Done;
        o.stage = Stage::GmailMake;
        o.provider = Some(Provider::Gmail);
        o.look = Some(Provider::Gmail.look());
        o.address = "demo.user@gmail.example".to_owned();
        o.connected_at = Some(0.0);
    }),
    ("setup", |s| {
        put(s, Act::Pour);
    }),
    ("setup-sort", |s| {
        put(s, Act::Sort);
    }),
    ("setup-sort-key", |s| {
        let x = put(s, Act::Sort);
        x.brain = Brain::Pick(Some(AiProviderId::Anthropic));
        s.mail.ai_key_input = TextEdit::new("demo-key-not-real-0000").secure();
    }),
    ("setup-sort-gemini", |s| {
        let x = put(s, Act::Sort);
        x.brain = Brain::Pick(Some(AiProviderId::Gemini));
    }),
    // OpenCode, as it stands on this Mac: not there (then it's a quiet line, not a tile), there and
    // not running, and connected with nothing but its free models.
    ("setup-sort-opencode-missing", |s| {
        let x = put(s, Act::Sort);
        x.offered = OFFERED.to_vec();
        x.played = Open::Missing;
        x.brain = Brain::Pick(Some(AiProviderId::OpenCode));
    }),
    ("setup-sort-opencode", |s| {
        put(s, Act::Sort).brain = Brain::Pick(Some(AiProviderId::OpenCode));
    }),
    ("setup-sort-opencode-on", |s| {
        let x = put(s, Act::Sort);
        x.played = super::open::PLAYED_ON;
        x.brain = Brain::Pick(Some(AiProviderId::OpenCode));
    }),
    ("setup-sort-quiet", |s| {
        put(s, Act::Sort).offered = OFFERED.to_vec();
    }),
    ("setup-sort-refused", |s| {
        let x = put(s, Act::Sort);
        x.brain = Brain::Refused(AiProviderId::Anthropic, super::view::NO_ANSWER.to_owned());
        s.mail.ai_key_input = TextEdit::new("demo-key-not-real-0000").secure();
    }),
    ("setup-sort-ai", |s| {
        let x = put(s, Act::Sort);
        x.brain = Brain::On(Some(AiProviderId::Anthropic), 0.0);
        x.plug = super::sim::Body::new(super::READS, super::READS);
    }),
    ("setup-sort-mac", |s| {
        put(s, Act::Sort).brain = Brain::On(None, 0.0);
    }),
    ("setup-play", |s| {
        put(s, Act::Play);
    }),
    ("setup-yours", |s| {
        put(s, Act::Yours).toast = super::sim::Body::new(super::TOAST_HOME, super::TOAST_HOME);
    }),
];
