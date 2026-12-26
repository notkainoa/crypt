//! Unsubscribing through OpenCode's agent, the ladder's rung after one-click and the list's
//! address (the app offers it where a list has only a page and OpenCode is connected): the page's
//! address and the account's own go to the connected OpenCode server, whose agent opens the page
//! in a browser and finishes it (session.rs). The page must be one one-click could post to. One
//! run a page at a time; only the agent's "done" marks the list unsubscribed (`unsubscribed`, how
//! "agent"), which is what later mail from the list is measured against.
use super::*;
use inbox_store::unsubscribe::Unsubscribe;
use std::sync::atomic::Ordering;

mod session;

pub(super) use session::Said as Outcome;

/// Pages an agent is finishing now: profile, account and page (one engine a profile, but several
/// in one process under the two-server tests). By page, not by list: lists on one sending
/// service share its host.
static RUNNING: std::sync::Mutex<BTreeSet<(PathBuf, String, String)>> = std::sync::Mutex::new(BTreeSet::new());

/// One run's place in RUNNING, given back when it ends.
pub(super) struct Run((PathBuf, String, String));

fn refused(reason: &'static str) -> Fault {
    Fault::Provider(s::ProviderFailure::local(s::FailureKind::Refused, reason))
}

impl Worker {
    /// Hand message `message`'s list page to OpenCode's agent; the answer comes when it's done.
    pub(super) fn unsub_agent(&mut self, id: u64, a: String, message: String, u: &Unsubscribe) -> Result<()> {
        let url = u.https.first().cloned().ok_or(Fault::Invalid)?;
        // Its page and the person's address would go to an AI, which this account's mail doesn't.
        if self.ai_off_for(&a) {
            return Err(Fault::Provider(s::ProviderFailure::local(s::FailureKind::Permission, crate::ai::chat_engine::ACCOUNT_OFF)));
        }
        let Some(client) = self.open_agent() else {
            return Err(Fault::Provider(s::ProviderFailure::local(s::FailureKind::Permission, "openCodeOff")));
        };
        if self.path == NetworkPath::Offline {
            return Err(Fault::Offline);
        }
        let address = self.store.select_from(&a, None, &[])?.address;
        let place = (self.dir.clone(), a.clone(), url.clone());
        if !RUNNING.lock().unwrap_or_else(|p| p.into_inner()).insert(place.clone()) {
            return Err(Fault::Busy);
        }
        let host = reqwest::Url::parse(&url).ok().and_then(|p| p.host_str().map(str::to_owned)).unwrap_or_default();
        let title = format!("Unsubscribe from {host}");
        let test = self.fixture;
        let (mine, generation) = (self.open.generation.load(Ordering::SeqCst), self.open.generation.clone());
        crate::log::note("unsubscribe: handed to OpenCode's agent", &host);
        self.jobs.spawn(async move {
            let result = caught("unsubscribe", async {
                // One-click's own rule for where a message may send anyone (nothing is sent here).
                source_gmail::one_click_gate(&url, test).await.map_err(Fault::from)?;
                // Disconnected, or no AI chosen, since it was asked: it goes no further.
                let connected = || generation.load(Ordering::SeqCst) == mine;
                if !connected() {
                    return Ok(Outcome::Off);
                }
                if !client.answers().await {
                    return Ok(Outcome::Away);
                }
                Ok(session::unsubscribe(&client.base, &client.password, &url, &address, &title, connected).await)
            })
            .await;
            Done::UnsubscribedAgent { id, a, message, run: Run(place), generation: mine, result }
        });
        Ok(())
    }
    pub(super) fn unsub_agent_done(&mut self, id: u64, a: String, message: String, run: Run, generation: u64, result: Result<Outcome>) {
        RUNNING.lock().unwrap_or_else(|p| p.into_inner()).remove(&run.0);
        // Turned off in the very moment it ended: what it said doesn't count.
        let result = match result {
            Ok(Outcome::Away) if generation != self.open.generation.load(Ordering::SeqCst) => Ok(Outcome::Off),
            Ok(said) if said != Outcome::Off && generation != self.open.generation.load(Ordering::SeqCst) => Ok(Outcome::Stopped),
            said => said,
        };
        let answer = match result {
            Ok(Outcome::Done) => match self.store.unsubscribed(&a, &message, "agent", submission::now()) {
                Ok(()) => {
                    // The reader says when it was done (header.unsubscribe.done_ms).
                    crate::log::ok_or_note("change not announced", self.changed(vec![a.clone()], vec![], false, false, true, false));
                    Ok(Answer::Configured)
                }
                Err(e) => Err(e.into()),
            },
            Ok(Outcome::SignIn) => Err(refused("unsubscribeSignIn")),
            Ok(Outcome::NoBrowser) => Err(refused("unsubscribeNoBrowser")),
            Ok(Outcome::Failed) => Err(refused("unsubscribeAgentFailed")),
            Ok(Outcome::Off) => Err(refused("unsubscribeOff")),
            Ok(Outcome::Stopped) => Err(refused("unsubscribeStopped")),
            Ok(Outcome::Away) => Err(Fault::Provider(s::ProviderFailure::local(s::FailureKind::Unavailable, "openCodeAway"))),
            Err(f) => Err(f),
        };
        crate::log::note("unsubscribe: OpenCode's agent finished", if answer.is_ok() { "done" } else { "not done" });
        self.reply(id, answer);
    }
}
