//! OpenCode in the AI step: how this Mac's stands, in the words Settings has for it, and the one next
//! thing to do, in the place of the others' key. Looking, starting and connecting are Settings' own
//! (`Event::OpenCode…`) and send no mail; sorting waits for "Turn on AI" as with every other.

use inbox_api::{AiProviderId, OpenCodeHere};

use super::Setup;
use crate::app::App;
use crate::words as w;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Open {
    /// Not known yet.
    Looking,
    Missing,
    Old,
    /// Here, and not running.
    Stopped,
    /// Running, or another server's, and not connected.
    Found,
    Starting,
    Connecting,
    /// Connected. `free`: it has only models that sort and write nothing.
    On { free: bool },
}

/// What the rehearsal's connects to.
pub const PLAYED_ON: Open = Open::On { free: true };
/// How long the rehearsal's takes to start.
pub(super) const STARTS_IN: f64 = 1.4;

impl Open {
    pub fn words(self) -> &'static str {
        match self {
            Open::Looking => w::OPENCODE_LOOKING,
            Open::Missing => w::OPENCODE_MISSING,
            Open::Old => w::OPENCODE_OLD,
            Open::Stopped => w::OPENCODE_STOPPED,
            Open::Found => "Running, not connected",
            Open::Starting => w::OPENCODE_STARTING,
            Open::Connecting => w::OPENCODE_CONNECTING,
            Open::On { .. } => "Sorts with",
        }
    }
    /// It's on this Mac, or connected elsewhere: worth a tile of its own.
    pub fn here(self) -> bool {
        !matches!(self, Open::Looking | Open::Missing)
    }
}

pub fn open(s: &App, x: &Setup) -> Open {
    if x.rehearsal.is_some() {
        return x.played;
    }
    let state = s.mail.opencode();
    if state.busy {
        return if state.starting { Open::Starting } else { Open::Connecting };
    }
    let Some(status) = &state.status else { return Open::Looking };
    if status.on {
        let models = s.mail.ai.models.get(&AiProviderId::OpenCode).map_or(&[][..], |l| &l.models);
        return Open::On { free: !models.is_empty() && models.iter().all(|m| m.sorts_only) };
    }
    if status.address.is_some() {
        return Open::Found;
    }
    match status.here {
        OpenCodeHere::Unknown => Open::Looking,
        OpenCodeHere::Missing => Open::Missing,
        OpenCodeHere::Old => Open::Old,
        OpenCodeHere::Stopped => Open::Stopped,
        OpenCodeHere::Running => Open::Found,
    }
}

/// The buttons there are for it, the page's one next step last. None while it's looked for, started or
/// connected.
pub fn buttons(s: &App, x: &Setup) -> &'static [&'static str] {
    match open(s, x) {
        Open::Looking | Open::Starting | Open::Connecting => &[],
        Open::Missing | Open::Old => &["setup-open-look", "setup-open-get"],
        Open::Stopped => &["setup-open-start"],
        Open::Found => &["setup-open-connect"],
        Open::On { .. } if sorter(s, x).is_none() => &["setup-open-model"],
        Open::On { .. } => &["setup-open-model", "setup-turn-on"],
    }
}

/// The model it sorts with, by its id, once there is one.
pub fn sorter(s: &App, x: &Setup) -> Option<String> {
    if x.rehearsal.is_some() {
        return matches!(x.played, Open::On { .. }).then(|| "Jev 1.13 Free".to_owned());
    }
    let c = s.mail.ai.config.as_ref().filter(|c| c.provider == AiProviderId::OpenCode && !c.triage_model.is_empty())?;
    Some(c.triage_model.clone())
}

/// Whether that model only sorts. Those are asked about mail that comes in from then on, never about
/// what's here already (the engine's `opencode.rs`); one that writes reads the recent mail too.
pub fn new_only(s: &App, x: &Setup) -> bool {
    if x.rehearsal.is_some() {
        return true;
    }
    let Some(now) = sorter(s, x) else { return false };
    s.mail.ai.models.get(&AiProviderId::OpenCode).is_some_and(|l| l.models.iter().any(|m| m.id == now && m.sorts_only))
}
