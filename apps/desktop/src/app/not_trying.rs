//! No try-out of the first run in a release or a browser (`trying.rs`): the engine has every command.

use super::*;

pub(crate) struct Trying;

impl App {
    pub(crate) fn try_out(&mut self) {}
    pub(super) fn played(&mut self, _: &Command) -> Option<u64> {
        None
    }
    pub(super) fn played_event(&mut self) -> Option<EngineEvent> {
        None
    }
    pub(super) fn playing(&self) -> bool {
        false
    }
}
