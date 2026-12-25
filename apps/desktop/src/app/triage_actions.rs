//! Suggested action execution handlers, safe URL verification, and AI draft insertion for
//! Aplos triage actions.
//!
//! Designed as a submodule of `app.rs` (`mod triage_actions;` wired by Wave C) mirroring
//! `app/chips.rs`, `app/write.rs`, and `app/followup.rs`.

use inbox_api::{
    ActionKind, ConfirmationPolicy, DraftTone, HomeSection, Key, KeySource, RecentSearchItem, SidebarBucket, SuggestedAction, TriageFile, TriageFiled, TriagePlace,
};
use rune::{PopupItem, PopupMenu, Tx};

use super::App;
use crate::compose::Mode;
use crate::host::Host;
use crate::mail::ai_state::AiReq;
use crate::mail::invite::Partstat;
use crate::mail::smart::Act as SmartAct;
use crate::mail::{Effect, Event, Item, NoticeKind, UndoRef};

const TRUSTED_PAYMENT_DOMAINS: &[&str] = &[
    "stripe.com",
    "paypal.com",
    "squareup.com",
    "square.site",
    "bill.com",
    "intuit.com",
    "xero.com",
    "adyen.com",
    "gocardless.com",
    "paddle.com",
    "lemonsqueezy.com",
    "wise.com",
    "melio.com",
    "ramp.com",
    "brex.com",
    "mercury.com",
    "chargebee.com",
    "recurly.com",
];

const TRUSTED_CARRIER_DOMAINS: &[&str] = &[
    "ups.com",
    "fedex.com",
    "usps.com",
    "dhl.com",
    "dhl.de",
    "royalmail.com",
    "canadapost-postescanada.ca",
    "auspost.com.au",
    "ontrac.com",
    "lasership.com",
    "aftership.com",
    "shop.app",
    "narvar.com",
    "route.com",
];

const TRUSTED_DOC_DOMAINS: &[&str] = &[
    "docusign.com",
    "docusign.net",
    "hellosign.com",
    "dropbox.com",
    "pandadoc.com",
    "google.com",
    "github.com",
    "gitlab.com",
    "linear.app",
    "notion.so",
    "figma.com",
];

const LINK_SHORTENERS: &[&str] = &[
    "bit.ly",
    "bitly.com",
    "tinyurl.com",
    "t.co",
    "ow.ly",
    "buff.ly",
    "rebrand.ly",
    "rb.gy",
    "shorturl.at",
    "cutt.ly",
    "is.gd",
    "v.gd",
    "goo.gl",
    "linktr.ee",
    "lnkd.in",
    "aka.ms",
    "s.id",
    "bl.ink",
    "tiny.cc",
    "t.ly",
    "short.io",
    "dub.sh",
    "amzn.to",
    "youtu.be",
];

/// Outcome of verifying a URL carried by a `SuggestedAction` (or HTML link).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UrlVerdict {
    /// Clean `https://` target aligned with sender or trusted third-party domain.
    Safe { url: String, domain: String },
    /// Valid `https://` target requiring explicit confirmation before opening.
    NeedsConfirm {
        url: String,
        domain: String,
        reasons: Vec<&'static str>,
    },
    /// Blocked unconditionally (non-https, credentials, IP literal, local host, impostor, or
    /// shortener on payment).
    Blocked { reason: &'static str },
}

/// Checks raw authority for `@` userinfo before URL parsing / tracker unwrapping.
fn has_raw_userinfo(url: &str) -> bool {
    url.split_once("://")
        .and_then(|(_, rest)| rest.split(['/', '?', '#']).next())
        .is_some_and(|auth| auth.contains('@'))
}

/// Said when a button has no address to open (`chips::leads_somewhere` keeps such ones off).
const NOWHERE: &str = "This email has no link to open for that.";
const PAY_REASON: &str = "Confirm the payment domain before continuing.";
const OTHER_SITE: &str = "Destination domain differs from the sender's domain.";

/// How long a question must have been up before a yes to it counts: the press that asked it, made
/// twice or held, never answers it too.
const OWN_PRESS: std::time::Duration = std::time::Duration::from_millis(400);
/// Whether a yes to a question asked at `asked` may still be the press that asked it.
fn own_press(asked: std::time::Instant) -> bool {
    #[cfg(test)]
    if let Some(own) = tests::OWN.get() {
        return own;
    }
    asked.elapsed() < OWN_PRESS
}
/// Said when a yes came sooner.
const TOO_SOON: &str = "Nothing was opened. Press it again if you meant to.";
/// The same of an invitation's answer.
const NOT_ANSWERED: &str = "Nothing was answered. Press it again if you meant to.";
/// A row's sign-in link, as the question about it knows it (`action_pill`).
pub(crate) const SIGN_IN: &str = "signin";

/// Opening a sign-in's page, as the question about it knows it.
pub(crate) fn sign_in(link: String) -> SuggestedAction {
    let mut open = SuggestedAction::new(SIGN_IN, ActionKind::OpenLink, inbox_api::ActionSlot::RowPrimary, "Sign in");
    open.url = Some(link);
    open
}

/// Where an action was pressed, known at the press.
#[derive(Clone, Debug)]
pub(super) struct Press {
    /// On a mail's row, not under the open mail.
    pub on_row: bool,
    /// Its button, for a question to open at. None: it has none on screen, and a question opens at a
    /// place that's always there.
    pub at: Option<String>,
}

/// What `App::mail.ai.asking` holds of a question with no button of its own.
const NO_BUTTON: &str = "question";
/// Where a question opens: at its button, or at a place that's always there.
fn place_of(at: Option<String>) -> rune::PopupAnchor {
    at.map_or_else(|| rune::PopupAnchor::Point(crate::theme::frame::window_width() / 2.0, 96.0), rune::PopupAnchor::Key)
}
/// Said when a button's own content is missing.
const NOTHING: &str = "This email has nothing for that button.";

/// On a row nobody has read the mail yet, and anybody can send one, from a site of their own too: a
/// page opens from there only after a question that names the site. All but tracking on a carrier's
/// own site, one of those listed here.
fn asked_on_a_row(verdict: UrlVerdict, kind: ActionKind) -> UrlVerdict {
    match verdict {
        UrlVerdict::Safe { url, domain } if !(kind == ActionKind::TrackPackage && is_trusted_for_kind(kind, &domain)) => UrlVerdict::NeedsConfirm { url, domain, reasons: Vec::new() },
        other => other,
    }
}

/// What's said before a link is opened: the site it really goes to, then everything that doesn't
/// look right about it. That it's the sender's own site isn't said: it is a stranger's too.
fn confirm_lines(action: &SuggestedAction, domain: &str, reasons: &[&'static str]) -> Vec<String> {
    let pay = action.kind == ActionKind::PayInvoice;
    // The link's own words, where the engine quotes them: the button is only one verb of it.
    let quoted = action.detail.as_deref().and_then(|d| d.strip_prefix("Opens \u{201c}")).and_then(|d| d.split_once('\u{201d}')).map(|(words, _)| words);
    let mut lines = vec![match (pay, quoted) {
        (true, _) => format!("{} on {domain}?", if action.label.starts_with("Pay ") { action.label.trim_end_matches(" online") } else { "Pay" }),
        (false, _) if action.id == SIGN_IN => format!("Sign in on {domain}?"),
        (false, Some(words)) => format!("Open \u{201c}{words}\u{201d} on {domain}?"),
        (false, None) => format!("Open {domain} in browser?"),
    }];
    let doubts: Vec<String> = reasons
        .iter()
        .filter(|r| **r != PAY_REASON)
        .map(|r| if *r == OTHER_SITE { "This isn't the sender's own site.".to_owned() } else { (*r).to_owned() })
        .collect();
    if doubts.is_empty() && pay && TRUSTED_PAYMENT_DOMAINS.contains(&domain) {
        lines.push("A payment service many companies use.".to_owned());
    }
    lines.extend(doubts);
    lines
}

fn is_trusted_for_kind(kind: ActionKind, registrable: &str) -> bool {
    match kind {
        ActionKind::PayInvoice => TRUSTED_PAYMENT_DOMAINS.contains(&registrable),
        ActionKind::TrackPackage => TRUSTED_CARRIER_DOMAINS.contains(&registrable),
        ActionKind::ReviewDoc => TRUSTED_DOC_DOMAINS.contains(&registrable),
        _ => false,
    }
}

/// Verifies a suggested-action URL (or HTML link) with dual pre-unwrap and post-unwrap inspection,
/// fixing the `app.rs:5230` unwrap-before-lookup bug and checking all `LinkCheck` flags
/// (`credentials`, `ip_host`, `punycode`, `port`, `mismatch`, `hidden_chars`).
pub fn verify_action_url(
    kind: ActionKind,
    raw_url: &str,
    anchor_text: &str,
    expected_domain: Option<&str>,
    has_impostor: bool,
    force_confirm: bool,
) -> UrlVerdict {
    if has_impostor && matches!(kind, ActionKind::PayInvoice | ActionKind::TrackPackage) {
        return UrlVerdict::Blocked {
            reason: "Blocked because this message looks suspicious.",
        };
    }
    let trimmed = raw_url.trim();
    if has_raw_userinfo(trimmed) {
        return UrlVerdict::Blocked {
            reason: "Link blocked because it contains embedded credentials.",
        };
    }
    // Unwrap known redirectors/trackers while inspecting BOTH raw and resolved URLs.
    let unwrapped = crate::mail::trackers::unwrap(trimmed).unwrap_or_else(|| trimmed.to_owned());
    if has_raw_userinfo(&unwrapped) {
        return UrlVerdict::Blocked {
            reason: "Link blocked because it contains embedded credentials.",
        };
    }
    let Ok(parsed) = url::Url::parse(&unwrapped) else {
        return UrlVerdict::Blocked {
            reason: "Only verified https links to public domains can be opened here.",
        };
    };
    if parsed.scheme() != "https"
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.port().is_some_and(|p| p != 443)
        || !inbox_html::fetch_allowed(parsed.as_str())
    {
        return UrlVerdict::Blocked {
            reason: "Only verified https links to public domains can be opened here.",
        };
    }

    let raw_check = inbox_html::check_link(anchor_text, trimmed);
    let dest_check = inbox_html::check_link(anchor_text, parsed.as_str());
    for check in [&raw_check, &dest_check].into_iter().flatten() {
        if check.credentials {
            return UrlVerdict::Blocked {
                reason: "Link blocked because it contains credentials.",
            };
        }
        if check.ip_host {
            return UrlVerdict::Blocked {
                reason: "Links to raw IP addresses cannot be opened from AI actions.",
            };
        }
        if check.port.is_some() {
            return UrlVerdict::Blocked {
                reason: "Links with non-standard ports cannot be opened from AI actions.",
            };
        }
    }
    let registrable = dest_check
        .as_ref()
        .map(|c| c.domain.clone())
        .filter(|d| !d.is_empty())
        .unwrap_or_else(|| {
            parsed
                .host_str()
                .map(inbox_html::registrable_domain)
                .unwrap_or_default()
        });
    if registrable.is_empty() || !registrable.contains('.') {
        return UrlVerdict::Blocked {
            reason: "Only verified https links to public domains can be opened here.",
        };
    }

    let is_shortener = LINK_SHORTENERS.contains(&registrable.as_str());
    if kind == ActionKind::PayInvoice && is_shortener {
        return UrlVerdict::Blocked {
            reason: "Shortened payment links are blocked for safety.",
        };
    }

    let mut reasons = Vec::new();
    if kind == ActionKind::PayInvoice {
        reasons.push(PAY_REASON);
    }
    if has_impostor {
        reasons.push("This sender looks unusual.");
    }
    if is_shortener {
        reasons.push("Link goes through a URL shortener.");
    }
    if [&raw_check, &dest_check]
        .into_iter()
        .flatten()
        .any(|c| c.mismatch)
    {
        reasons.push("Link text names a different domain than its destination.");
    }
    if [&raw_check, &dest_check]
        .into_iter()
        .flatten()
        .any(|c| c.punycode)
    {
        reasons.push("Destination uses internationalized characters (punycode).");
    }
    if [&raw_check, &dest_check]
        .into_iter()
        .flatten()
        .any(|c| c.hidden_chars)
    {
        reasons.push("Link text contained hidden formatting characters.");
    }

    let aligned = expected_domain
        .map(inbox_html::registrable_domain)
        .is_some_and(|d| d == registrable);
    if !aligned && !is_trusted_for_kind(kind, &registrable) {
        reasons.push(OTHER_SITE);
    }

    if force_confirm || !reasons.is_empty() {
        UrlVerdict::NeedsConfirm {
            url: parsed.to_string(),
            domain: registrable,
            reasons,
        }
    } else {
        UrlVerdict::Safe {
            url: parsed.to_string(),
            domain: registrable,
        }
    }
}

/// A conversation's place as the person set it (neither: the engine's to decide).
type Placed = (Option<SidebarBucket>, Option<HomeSection>);

/// Mail the person filed at once, for Undo: a move, and the sender's rule it was then made.
pub struct Filing {
    /// Its number in Z's history (`UndoRef::Filed`).
    id: u64,
    /// The conversation it began with, its subject, and where it was put.
    key: Key,
    subject: Option<String>,
    dest: String,
    /// Whose it is (their name), and the others of theirs in the list as it was filed: what the offer
    /// to do the same for the sender names and counts. Its own row has left the list by the time
    /// that's pressed.
    pub(super) sender: Option<String>,
    pub(super) others: Vec<Key>,
    /// Part of that list wasn't loaded, so there may be more.
    rest: bool,
    /// What undoes it, and where the conversation was, as the engine answered; None until it has.
    back: Option<TriageFiled>,
    /// How many of its requests the engine hasn't answered.
    pub(super) waiting: usize,
    /// Undo came before the answer did: it goes back once that's here.
    wanted: bool,
}

/// The most filings kept to be taken back, as many as Z's history holds.
const FILINGS: usize = 100;

/// What a place is called: `label` where it's given.
fn place_name(bucket: Option<SidebarBucket>, section: Option<HomeSection>, label: String) -> String {
    match (label.trim().is_empty(), bucket, section) {
        (false, ..) => label,
        (true, Some(SidebarBucket::Home) | None, Some(sec)) => sec.label().to_owned(),
        (true, Some(b), _) => b.label().to_owned(),
        (true, None, None) => "here".to_owned(),
    }
}

impl App {
    /// Drains queued Wave-B UI requests (tone-shift drafts, `see_full` signals, pending actions)
    /// and applies newly arrived `mail.ai.draft` replies into the open composer when safe.
    pub(super) fn triage_actions_tick(&mut self, mut tx: Option<&mut Tx>) {
        if let Some((key, instruction, tone)) = crate::parts::compose::take_pending_draft_req() {
            self.mail.ai.ask(AiReq::DraftReply {
                key,
                instruction,
                tone,
            });
        }
        for key in crate::parts::thread::summary::take_see_full_signals() {
            self.record_see_full_signal(key);
        }
        let pending = crate::parts::chips::take_pending_actions();
        for (key, action, anchor) in pending {
            self.execute_suggested_action(key, &action, Press { on_row: true, at: Some(anchor) }, false, tx.as_deref_mut());
        }
    }

    /// Inserts a quick reply or AI draft above an untouched signature with the Existing-Draft
    /// Collision Guard (`app.rs:chip_into_draft` replacement).
    pub(super) fn chip_into_draft_safe(&mut self, words: &str, replace: bool) -> bool {
        if crate::parts::compose::insert_ai_draft(&mut self.composer, words, replace) {
            return true;
        }
        if self.composer.draft.is_some() {
            self.composer.line = Some((
                "Existing draft kept — click Insert AI draft to replace.".to_owned(),
                false,
            ));
            self.composer.revision += 1;
        }
        false
    }

    /// Applies `mail.ai.draft` into the open composer if it matches the open reply thread and the
    /// user has not typed conflicting words.
    pub(super) fn apply_ai_draft_from_state(&mut self) -> bool {
        let Some((draft_key, ai_draft)) = self.mail.ai.draft.clone() else {
            return false;
        };
        if ai_draft.text.trim().is_empty() {
            return false;
        }
        let matches_open = self
            .composer
            .draft
            .as_ref()
            .and_then(|d| d.thread_key())
            .is_some_and(|tk| tk == draft_key);
        if !matches_open {
            return false;
        }
        self.chip_into_draft_safe(&ai_draft.text, false)
    }

    /// Records `"see_full"` learning signal when the user explicitly switches Summary -> Full.
    pub(super) fn record_see_full_signal(&mut self, key: Key) {
        self.mail.ai.ask(AiReq::Signal {
            key,
            signal: "see_full".to_owned(),
        });
    }

    /// Dismisses a suggested action pill and reports it to the engine.
    pub(super) fn dismiss_suggested_action(&mut self, key: Key, action_id: String) {
        self.mail.ai.ask(AiReq::DismissAction { key, action_id });
    }

    /// The other conversations in the list from the sender of `key`: what a rule for them moves
    /// along with it.
    fn others_from_sender(&self, key: &Key) -> Vec<Key> {
        let Some(address) = self.sender_address(key) else { return Vec::new() };
        self.mail
            .list()
            .held()
            .iter()
            .filter_map(|r| match r {
                inbox_api::Row::Thread(t) | inbox_api::Row::Member { row: t, .. } => Some(t),
                _ => None,
            })
            .filter(|t| t.key != *key && t.key.account == key.account && t.facts.sender_address.as_deref().is_some_and(|a| a.trim().eq_ignore_ascii_case(&address)))
            .map(|t| t.key.clone())
            .collect()
    }

    /// Whether the list on screen has more than is loaded of it: what isn't can't be moved with a rule.
    fn part_loaded(&self) -> bool {
        let list = self.mail.list();
        list.lo() > 0 || list.end() < list.total()
    }

    /// Who a rule made on this conversation is for: the last to write in it but the person, as the
    /// engine keeps it. Their name, short enough for a button, and their address.
    fn rule_sender(&self, key: &Key) -> Option<(String, String)> {
        let theirs = |a: &str| !self.mail.is_mine(a) && self.mail.own_account(a).is_none();
        let from_row = self.mail.summary(key).and_then(|s| {
            let newest = s.facts.sender_address.clone().filter(|a| theirs(a)).map(|a| (s.facts.sender.clone(), a));
            newest.or_else(|| s.people.iter().rev().find(|p| p.sender && !p.me).and_then(|p| Some((p.name.clone(), p.address.clone()?))))
        });
        let (name, address) = from_row.or_else(|| {
            let page = self.mail.reader().page.as_ref().filter(|p| p.key == *key)?;
            let from = &page.messages.iter().rev().find(|m| !m.from_me)?.header.from;
            Some((from.name.clone(), from.address.clone()?))
        })?;
        let address = address.trim().to_lowercase();
        let name = match crate::parts::rows::without_relay(&name).trim() {
            "" => crate::parts::rows::short_address(&address),
            name if name.contains('@') => crate::parts::rows::short_address(name),
            name => name.to_owned(),
        };
        let short = if name.chars().count() <= 24 { name } else { format!("{}…", name.chars().take(23).collect::<String>().trim_end()) };
        (!address.is_empty()).then_some((short, address))
    }

    fn sender_address(&self, key: &Key) -> Option<String> {
        self.rule_sender(key).map(|(_, address)| address)
    }

    fn file(&mut self, filing: u64, keys: Vec<Key>, (bucket, section): Placed, remember_sender: bool) {
        if let Some(f) = self.filings.iter_mut().find(|f| f.id == filing) {
            f.waiting += 1;
        }
        // A picked one that's moved isn't picked any more: it leaves the list, and the next key would
        // act on it unseen.
        self.mail.let_go(&keys);
        self.mail.ai.ask(AiReq::File(filing, TriageFile { keys, to: TriagePlace { bucket, section }, remember_sender }));
    }

    /// A wrong pick put right in one press: out of Needs you and into Updates, where it's still
    /// in the inbox. The notice says so, takes it back, and offers the same for the sender.
    pub(super) fn not_needed(&mut self, key: Key, tx: Option<&mut Tx>) {
        if !self.mail.in_needs_you(&key) {
            return;
        }
        let to = HomeSection::Updates;
        self.move_triage_thread(key, Some(SidebarBucket::Home), Some(to), to.label().to_owned(), tx);
    }

    /// Manually moves a conversation to an Aplos bucket or Home section (`remember_sender: false`)
    /// and surfaces a calm toast with Undo and a 1-click "Always for [Sender]" that says how many
    /// more it would move.
    pub(super) fn move_triage_thread(
        &mut self,
        key: Key,
        bucket: Option<SidebarBucket>,
        section: Option<HomeSection>,
        label: String,
        mut tx: Option<&mut Tx>,
    ) {
        if bucket.is_none() && section.is_none() {
            return;
        }
        let dest = place_name(bucket, section, label);
        let filing = self.new_filing(&key, &dest);
        let offer = self.filings.last().and_then(|f| Some((f.sender.clone()?, f.others.len(), f.rest)));
        self.file(filing, vec![key.clone()], (bucket, section), false);
        let now = tx.as_deref().map_or_else(|| self.mail.last_now(), |t| t.clock());
        let undo = match offer {
            Some((sender, more, rest)) => UndoRef::AlwaysFile { filing, key, bucket, section, sender, label: dest.clone(), more, rest },
            None => UndoRef::Filed(filing),
        };
        let fx = self.mail.compose_notice(NoticeKind::Moved, format!("Moved to {dest}"), None, undo, crate::mail::UNDO_SECS, now);
        self.run(fx, tx.as_deref_mut());
    }

    /// The same for what is picked: all of them at once, under one notice and one Undo.
    pub(super) fn move_triage(&mut self, keys: Vec<Key>, bucket: Option<SidebarBucket>, section: Option<HomeSection>, label: String, mut tx: Option<&mut Tx>) {
        match keys.as_slice() {
            [] => {}
            [one] => self.move_triage_thread(one.clone(), bucket, section, label, tx),
            [first, ..] => {
                let dest = place_name(bucket, section, label);
                let (filing, n) = (self.new_filing(first, &dest), keys.len());
                // Everything picked, and only some of it read so far: how many moved is said.
                let all = if self.mail.picking_everything() { self.mail.picked_count() } else { n };
                self.file(filing, keys, (bucket, section), false);
                let now = tx.as_deref().map_or_else(|| self.mail.last_now(), |t| t.clock());
                let fx = self.mail.step(Event::ClearPicks, now);
                self.run(fx, tx.as_deref_mut());
                let fx = self.mail.compose_notice(NoticeKind::Moved, crate::words::moved_several(&dest, n, all), None, UndoRef::Filed(filing), crate::mail::UNDO_SECS, now);
                self.run(fx, tx);
            }
        }
    }

    /// Keeps the sender's mail there from now on (`remember_sender: true`), takes what's in the
    /// list from them along, and says both, with Undo.
    pub(super) fn always_file_sender(
        &mut self,
        key: Key,
        bucket: Option<SidebarBucket>,
        section: Option<HomeSection>,
        label: String,
        mut tx: Option<&mut Tx>,
    ) {
        let dest = place_name(bucket, section, label);
        // The move this follows is taken back with it.
        let follows = self.filings.last().filter(|f| f.key == key && f.dest == dest && !f.wanted).map(|f| f.id);
        let filing = follows.unwrap_or_else(|| self.new_filing(&key, &dest));
        // Exactly what was offered: that sender, those conversations.
        let (sender, others, rest) = self.filings.iter().find(|f| f.id == filing).map_or((None, Vec::new(), false), |f| (f.sender.clone(), f.others.clone(), f.rest));
        let sender = sender.unwrap_or_else(|| "This sender".to_owned());
        let more = others.len();
        let keys = std::iter::once(key).chain(others).collect();
        self.file(filing, keys, (bucket, section), true);
        let now = tx.as_deref().map_or_else(|| self.mail.last_now(), |t| t.clock());
        let said = crate::words::rule_made(&sender, &dest, more, more, rest);
        let fx = self.mail.compose_notice(NoticeKind::Moved, said, None, UndoRef::Filed(filing), crate::mail::UNDO_SECS, now);
        self.run(fx, tx.as_deref_mut());
    }

    /// A move of `key` about to be made, kept so Undo can take it back: its number.
    pub(super) fn new_filing(&mut self, key: &Key, dest: &str) -> u64 {
        let open = || self.mail.reader().page.as_ref().filter(|p| p.key == *key).map(|p| p.title.clone());
        let subject = self.mail.summary(key).map(|s| s.facts.subject.clone()).or_else(open).map(|s| crate::words::subject(&s)).filter(|s| !s.trim().is_empty());
        let sender = self.rule_sender(key).map(|(name, _)| name);
        let (others, rest) = (self.others_from_sender(key), self.part_loaded());
        let id = self.next_filing;
        self.next_filing += 1;
        self.filings.push(Filing { id, key: key.clone(), subject, dest: dest.to_owned(), sender, others, rest, back: None, waiting: 0, wanted: false });
        if self.filings.len() > FILINGS {
            self.filings.remove(0);
        }
        id
    }

    /// Undo of a filing (`UndoRef::Filed`), whenever it was made: every conversation it moved goes
    /// back to where it was, and the sender's rule it made goes (or is what it was before). The
    /// engine leaves what has moved again since, and says so.
    pub(super) fn take_back_filing(&mut self, id: u64) {
        let Some(f) = self.filings.iter_mut().find(|f| f.id == id) else { return };
        f.wanted = true;
        if f.waiting > 0 {
            return;
        }
        if let Some(filed) = &f.back {
            let back = filed.back.clone();
            self.mail.ai.ask(AiReq::TakeBack(id, back));
        }
    }

    /// What the engine answered about filings and their Undo: kept, and said where the person should
    /// know (it's back; it moved again since; it didn't work). Whether there was anything.
    pub(super) fn filings_answered(&mut self, mut tx: Option<&mut Tx>) -> bool {
        let mut any = false;
        while let Some((id, result)) = self.mail.ai.filed.pop_front() {
            any = true;
            let Some(f) = self.filings.iter_mut().find(|f| f.id == id) else { continue };
            f.waiting = f.waiting.saturating_sub(1);
            // What the notice says of a rule is what the engine did, not what was offered.
            let mut corrected = None;
            let failed = match result {
                Ok(mut filed) => {
                    if filed.back.rule.is_some() {
                        let moved = filed.back.moves.iter().filter(|m| m.key != f.key).count();
                        if moved != f.others.len() {
                            corrected = Some(crate::words::rule_made(f.sender.as_deref().unwrap_or("This sender"), &f.dest, moved, f.others.len(), f.rest));
                        }
                    }
                    // Read now that it's made: asked with the filing, the list could come from before it.
                    if filed.back.rule.is_some() {
                        self.mail.ai.ask(AiReq::ListRules);
                    }
                    // The rule after its move: one Undo for both, to where the mail was before either.
                    if let Some(first) = f.back.take() {
                        for m in &mut filed.back.moves {
                            if let Some(was) = first.back.moves.iter().find(|w| w.key == m.key) {
                                *m = was.clone();
                            }
                        }
                        filed.stood = first.stood;
                    }
                    f.back = Some(filed);
                    None
                }
                Err(why) => Some((crate::words::not_filed(&f.dest, f.back.is_some(), why), f.back.is_none())),
            };
            let wanted = f.wanted;
            if let Some((words, gone)) = failed {
                // Nothing was moved, so Z goes on to what was done before it.
                if gone {
                    self.filings.retain(|f| f.id != id);
                    self.mail.forget_filing(id);
                }
                self.say_filed(NoticeKind::Failed, words, None, tx.as_deref_mut());
            } else if wanted {
                self.take_back_filing(id);
            } else if let Some(words) = corrected {
                self.mail.filed_now(None);
                let now = tx.as_deref().map_or_else(|| self.mail.last_now(), |t| t.clock());
                let fx = self.mail.compose_notice(NoticeKind::Moved, words, None, UndoRef::Filed(id), crate::mail::UNDO_SECS, now);
                self.run(fx, tx.as_deref_mut());
            } else {
                self.mail.filed_now(None);
            }
        }
        while let Some((id, result)) = self.mail.ai.taken_back.pop_front() {
            any = true;
            let Some(at) = self.filings.iter().position(|f| f.id == id) else { continue };
            let f = self.filings.remove(at);
            let filed = f.back.unwrap_or_default();
            if filed.back.rule.is_some() {
                self.mail.ai.ask(AiReq::ListRules);
            }
            let all = filed.back.moves.len();
            // The list says it with the notice, as every Undo's does, not half a second behind it.
            if result.is_ok() {
                self.mail.filed_now(Some(f.key.clone()));
            }
            match result {
                Ok(left) if left.is_empty() => {
                    let words = filed.stood.map_or_else(|| "Put back".to_owned(), |p| crate::words::back_in(&place_name(p.bucket, p.section, String::new())));
                    // Of several, how many: not the first one's subject, as if it were alone.
                    let (words, subject) = if all > 1 { (format!("{words}: {all}"), None) } else { (words, f.subject) };
                    self.say_filed(NoticeKind::Undone, words, subject, tx.as_deref_mut());
                }
                Ok(left) => self.say_filed(NoticeKind::Info, crate::words::moved_since(left.len(), all), None, tx.as_deref_mut()),
                Err(why) => self.say_filed(NoticeKind::Failed, crate::words::not_taken_back(&f.dest, all, why), None, tx.as_deref_mut()),
            }
        }
        any
    }

    fn say_filed(&mut self, kind: NoticeKind, words: String, subject: Option<String>, mut tx: Option<&mut Tx>) {
        let now = tx.as_deref().map_or_else(|| self.mail.last_now(), |t| t.clock());
        let fx = self.mail.compose_own_notice(kind, words, subject, UndoRef::None, crate::mail::NOTICE_SECS, now);
        self.run(fx, tx.as_deref_mut());
    }

    /// Records an opened thread into `mail.ai.recent_searches` optimistically and persists it to the engine.
    pub(super) fn record_recent_search_for_thread(&mut self, key: &Key) {
        let summary = self.mail.summary(key).cloned().or_else(|| {
            self.mail
                .ai
                .search
                .as_ref()
                .and_then(|(_, page)| page.hits.iter().find(|h| h.row.key == *key).map(|h| h.row.clone()))
        });
        let item = if let Some(s) = summary {
            let (sender_name, sender_address) = crate::parts::rows::who(&s);
            let preview = s
                .triage
                .as_ref()
                .and_then(|t| t.short_summary.clone())
                .filter(|w| !w.trim().is_empty())
                .unwrap_or_else(|| s.facts.preview.trim().to_owned());
            RecentSearchItem {
                thread_key: key.clone(),
                sender_name,
                sender_address,
                subject: crate::words::subject(&s.facts.subject),
                preview,
                touched_ms: inbox_core::time::now_ms(),
            }
        } else if let Some(page) = self.mail.reader().page.as_ref().filter(|p| p.key == *key) {
            let sender = page
                .messages
                .iter()
                .rev()
                .find(|m| !m.from_me)
                .or_else(|| page.messages.last());
            let sender_name = sender
                .map(|m| {
                    let n = m.header.from.name.trim();
                    if !n.is_empty() {
                        n.to_owned()
                    } else {
                        m.header.from.address.clone().unwrap_or_default()
                    }
                })
                .unwrap_or_default();
            let sender_address = sender.and_then(|m| m.header.from.address.clone());
            let preview = page
                .triage
                .as_ref()
                .and_then(|t| t.row.short_summary.clone())
                .unwrap_or_default();
            RecentSearchItem {
                thread_key: key.clone(),
                sender_name,
                sender_address,
                subject: crate::words::subject(&page.title),
                preview,
                touched_ms: inbox_core::time::now_ms(),
            }
        } else {
            return;
        };
        self.mail.ai.record_recent_search_local(item.clone());
        self.mail.ai.ask(AiReq::RecordRecentSearch(item));
    }

    /// Builds a crisp, polite follow-up bump draft for demo mode when no AI API key is configured.
    fn build_polite_followup_bump(&self, key: &Key) -> String {
        let first_name = self
            .mail
            .summary(key)
            .and_then(|s| {
                s.people
                    .iter()
                    .find(|p| !p.me)
                    .map(|p| crate::parts::rows::without_relay(&p.name))
                    .filter(|n| !n.is_empty() && !n.contains('@'))
                    .and_then(|n| n.split_whitespace().next())
                    .map(str::to_owned)
            })
            .or_else(|| {
                self.mail
                    .reader()
                    .page
                    .as_ref()
                    .filter(|p| p.key == *key)
                    .and_then(|p| p.messages.iter().rev().find(|m| !m.from_me))
                    .map(|m| crate::parts::rows::without_relay(&m.header.from.name))
                    .filter(|n| !n.is_empty() && !n.contains('@'))
                    .and_then(|n| n.split_whitespace().next())
                    .map(str::to_owned)
            });
        let raw_subject = self
            .mail
            .summary(key)
            .map(|s| s.facts.subject.as_str())
            .or_else(|| {
                self.mail
                    .reader()
                    .page
                    .as_ref()
                    .filter(|p| p.key == *key)
                    .map(|p| p.title.as_str())
            })
            .unwrap_or("");
        followup_text(first_name.as_deref(), raw_subject)
    }

    /// True when running in demo mode with no AI provider API key configured.
    fn demo_ai_unconfigured(&self) -> bool {
        self.mail.directory().demo()
            && self
                .mail
                .ai
                .config
                .as_ref()
                .is_none_or(|c| c.provider.needs_key() && c.key_source == KeySource::None)
    }

    /// Handles `Event::ComposeFromNotes { tone }` (`⌘J` / sparkle button in Reply and New Compose).
    pub(super) fn compose_from_notes(&mut self, tone: DraftTone, tx: &mut Tx) {
        let Some(d) = self.composer.draft.clone() else {
            return;
        };
        self.composer.ai_notes_tone = tone;
        if self.mail.ai.compose_notes_in_flight {
            return;
        }
        let end = self.composer.words_end().min(self.composer.body.text.len());
        let current = self.composer.body.text[..end].trim().to_owned();
        let body_snapshot = current.clone();
        let reuse_original = self
            .composer
            .last_ai_written_body
            .as_ref()
            .is_some_and(|(id, body)| *id == d.id && body.trim() == current)
            && self
                .composer
                .last_rough_notes
                .as_ref()
                .is_some_and(|(id, orig)| *id == d.id && !orig.trim().is_empty());
        let notes = if reuse_original {
            self.composer
                .last_rough_notes
                .as_ref()
                .map(|(_, orig)| orig.clone())
                .unwrap_or(current)
        } else if !current.is_empty() {
            self.composer.last_rough_notes = Some((d.id.clone(), current.clone()));
            current
        } else {
            self.composer.line = Some((
                crate::keys::here("Type a few rough notes first, then press ⌘J."),
                false,
            ));
            self.composer.revision += 1;
            tx.wake_at(tx.clock());
            return;
        };
        let thread_key = d.thread_key();
        let subject = (!self.composer.subject.text.trim().is_empty())
            .then(|| self.composer.subject.text.trim().to_owned())
            .or_else(|| (!d.fields.subject.trim().is_empty()).then(|| d.fields.subject.clone()));
        let recipient = d
            .fields
            .to
            .first()
            .cloned()
            .or_else(|| (!self.composer.to.text.trim().is_empty()).then(|| self.composer.to.text.trim().to_owned()));
        self.composer.line = None;
        self.composer.compose_notes_req = Some((d.id.clone(), body_snapshot));
        self.composer.revision += 1;
        self.mail.ai.ask(AiReq::ComposeFromNotes {
            thread_key,
            account: Some(d.account.clone()),
            notes,
            tone,
            subject,
            recipient,
        });
        self.pump();
        tx.wake_at(tx.clock());
    }

    /// Applies an arriving `AiComposeFromNotes` result into the active composer cleanly (with
    /// single-step Undo preserving the user's original rough notes). Drops results belonging to a
    /// closed/different draft and avoids silently clobbering text edited while the request ran.
    pub(super) fn apply_compose_notes_result(&mut self, ai_draft: inbox_api::AiDraft) {
        let Some((req_draft_id, req_body)) = self.composer.compose_notes_req.take() else {
            return;
        };
        let Some(active_id) = self.composer.draft.as_ref().map(|d| d.id.clone()) else {
            return;
        };
        if active_id != req_draft_id {
            return;
        }
        if !ai_draft.text.trim().is_empty() {
            let end = self.composer.words_end().min(self.composer.body.text.len());
            let current_now = self.composer.body.text[..end].trim();
            if current_now != req_body {
                self.composer.line = Some((
                    crate::keys::here("Draft ready, but you edited the text. Press ⌘J to rewrite."),
                    false,
                ));
                self.composer.revision += 1;
                return;
            }
            if crate::parts::compose::insert_ai_draft(&mut self.composer, &ai_draft.text, true) {
                self.composer.last_ai_written_body =
                    Some((active_id, ai_draft.text.trim().to_owned()));
                self.composer.line = None;
            }
        } else if let Some(problem) = ai_draft.problem.as_deref() {
            let msg = crate::words::draft_problem(problem, self.mail.directory().offline());
            self.composer.line = Some((msg.to_owned(), false));
            self.composer.revision += 1;
        }
    }

    /// Executes any `SuggestedAction` across all 20 `ActionKind` variants with safe URL checks,
    /// confirmation popovers for financial/untrusted links, "Never Reply Blind" Full-mode switch,
    /// and `TriageMarkActionExecuted` bookkeeping.
    pub(super) fn execute_suggested_action(
        &mut self,
        key: Key,
        action: &SuggestedAction,
        press: Press,
        confirmed: bool,
        mut tx: Option<&mut Tx>,
    ) {
        if action.confirm == ConfirmationPolicy::Blocked {
            self.show_triage_notice(
                NoticeKind::Failed,
                "Action blocked for safety.".to_owned(),
                tx.as_deref_mut(),
            );
            return;
        }
        if self.mail.ai.is_action_in_flight(&key, &action.id) {
            return;
        }

        match action.kind {
            ActionKind::QuickReply => {
                crate::parts::thread::summary::ensure_full(&key);
                let body = action
                    .draft_body
                    .clone()
                    .filter(|b| !b.trim().is_empty())
                    .unwrap_or_else(|| action.label.clone());
                self.dispatch_for_thread(key.clone(), Event::ReplyNewest, tx.as_deref_mut());
                if !self.chip_into_draft_safe(&body, false) && self.composer.draft.is_none() {
                    self.mail.ai.draft = Some((
                        key.clone(),
                        inbox_api::AiDraft {
                            text: body,
                            model: None,
                            problem: None,
                        },
                    ));
                    self.mail.ai.rev += 1;
                }
                self.mark_action_executed(key, &action.id);
            }
            ActionKind::AiDraftReply => {
                crate::parts::thread::summary::ensure_full(&key);
                let is_follow_up = action.label.eq_ignore_ascii_case("Follow up")
                    || self
                        .mail
                        .summary(&key)
                        .and_then(|s| s.triage.as_ref())
                        .is_some_and(|tr| tr.waiting_overdue);
                self.dispatch_for_thread(key.clone(), Event::ReplyNewest, tx.as_deref_mut());
                if !is_follow_up && (!self.mail.writes_with_ai() || crate::parts::chips::is_answered(&self.mail, &key)) {
                    // No AI to draft it, or only their own words to answer: the reply is open, for
                    // the person to write.
                } else if is_follow_up && (self.demo_ai_unconfigured() || !self.mail.ai.can_be_asked()) {
                    let body = action
                        .draft_body
                        .clone()
                        .filter(|b| !b.trim().is_empty())
                        .unwrap_or_else(|| self.build_polite_followup_bump(&key));
                    if !self.chip_into_draft_safe(&body, false) {
                        self.mail.ai.draft = Some((
                            key.clone(),
                            inbox_api::AiDraft {
                                text: body,
                                model: None,
                                problem: None,
                            },
                        ));
                        self.mail.ai.rev += 1;
                    }
                } else {
                    self.mail.ai.ask(AiReq::DraftReply {
                        key: key.clone(),
                        instruction: action.detail.clone().or_else(|| {
                            is_follow_up.then(|| {
                                "Write a polite, concise follow-up bump checking in on this thread.".to_owned()
                            })
                        }),
                        tone: is_follow_up.then(|| "concise".to_owned()),
                    });
                }
                self.mark_action_executed(key, &action.id);
            }
            ActionKind::ReplyAll => {
                crate::parts::thread::summary::ensure_full(&key);
                self.dispatch_for_thread(
                    key.clone(),
                    Event::Compose(Mode::ReplyAll),
                    tx.as_deref_mut(),
                );
                self.mark_action_executed(key, &action.id);
            }
            ActionKind::Archive => {
                let last = self.mail.last_change();
                self.dispatch_triage_event(Event::ArchiveItem(Item::Thread(key.clone())), tx.as_deref_mut());
                // Refused (an account that is only read, a full disk, new mail nobody has seen), it's
                // still to do.
                if self.mail.last_change() != last {
                    self.mark_action_executed(key, &action.id);
                }
            }
            ActionKind::Snooze => {
                self.dispatch_for_thread(
                    key.clone(),
                    Event::CommandsWith(crate::mail::commands::REMIND_VERB.into()),
                    tx.as_deref_mut(),
                );
            }
            ActionKind::FollowUp => {
                let own_last = self
                    .mail
                    .reader()
                    .page
                    .as_ref()
                    .filter(|p| p.key == key)
                    .and_then(|p| p.messages.last())
                    .is_some_and(|m| m.from_me);
                let overdue = self
                    .mail
                    .summary(&key)
                    .and_then(|s| s.triage.as_ref())
                    .is_some_and(|tr| tr.waiting_overdue);
                if own_last || overdue {
                    crate::parts::thread::summary::ensure_full(&key);
                    self.dispatch_for_thread(key.clone(), Event::ReplyNewest, tx.as_deref_mut());
                    if let Some(body) = action.draft_body.as_deref().filter(|b| !b.trim().is_empty()) {
                        if !self.chip_into_draft_safe(body, false) {
                            self.mail.ai.draft = Some((
                                key.clone(),
                                inbox_api::AiDraft {
                                    text: body.to_owned(),
                                    model: None,
                                    problem: None,
                                },
                            ));
                            self.mail.ai.rev += 1;
                        }
                    } else if self.demo_ai_unconfigured() || !self.mail.ai.can_be_asked() {
                        let body = self.build_polite_followup_bump(&key);
                        if !self.chip_into_draft_safe(&body, false) {
                            self.mail.ai.draft = Some((
                                key.clone(),
                                inbox_api::AiDraft {
                                    text: body,
                                    model: None,
                                    problem: None,
                                },
                            ));
                            self.mail.ai.rev += 1;
                        }
                    } else {
                        self.mail.ai.ask(AiReq::DraftReply {
                            key: key.clone(),
                            instruction: action.detail.clone().or_else(|| {
                                Some("Write a polite, concise follow-up bump checking in on this thread.".into())
                            }),
                            tone: Some("concise".into()),
                        });
                    }
                } else {
                    self.dispatch_for_thread(
                        key.clone(),
                        Event::CommandsWith(crate::mail::commands::FOLLOW_VERB.into()),
                        tx.as_deref_mut(),
                    );
                }
                self.mark_action_executed(key, &action.id);
            }
            ActionKind::OpenLink
            | ActionKind::TrackPackage
            | ActionKind::PayInvoice
            | ActionKind::ReviewDoc => {
                self.execute_url_action(key, action, press, confirmed, tx);
            }
            ActionKind::RsvpAccept | ActionKind::RsvpDecline | ActionKind::RsvpMaybe => {
                let answer = match action.kind {
                    ActionKind::RsvpAccept => Partstat::Accepted,
                    ActionKind::RsvpDecline => Partstat::Declined,
                    _ => Partstat::Tentative,
                };
                match tx.as_deref_mut() {
                    Some(tx) => {
                        if self.mail.open_key() != Some(&key) {
                            self.send(Event::Activate(Item::Thread(key.clone())), tx);
                        }
                        self.send_when_read(key, Event::AnswerInvitationAt(answer), tx);
                    }
                    None => {
                        self.step(Event::AnswerInvitationAt(answer));
                    }
                }
                // Not marked done here: the answer itself settles all three (`INVITE_ANSWER`).
            }
            ActionKind::AddToCalendar => {
                if action.url.is_some() {
                    self.execute_url_action(key, action, press, confirmed, tx);
                } else if let Some(detail) = action.detail.clone() {
                    self.run(vec![Effect::Copy(detail)], tx.as_deref_mut());
                    self.show_triage_notice(
                        NoticeKind::Info,
                        "Event details copied".to_owned(),
                        tx.as_deref_mut(),
                    );
                    self.mark_action_executed(key, &action.id);
                } else {
                    self.show_triage_notice(NoticeKind::Failed, NOTHING.to_owned(), tx);
                }
            }
            ActionKind::Unsubscribe => {
                let msg_id = self
                    .mail
                    .reader()
                    .page
                    .as_ref()
                    .filter(|p| p.key == key)
                    .and_then(|p| p.messages.iter().rev().find(|m| m.header.unsubscribe.is_some()))
                    .map(|m| m.header.id.clone());
                if let Some(id) = msg_id {
                    // Defer marking executed until the user confirms `Event::UnsubscribeNow`.
                    self.mail.pending_unsub_ai_action.insert(id.clone(), action.id.clone());
                    self.dispatch_for_thread(key.clone(), Event::Unsubscribe(id), tx.as_deref_mut());
                } else if action.url.is_some() {
                    self.execute_url_action(key, action, press, confirmed, tx);
                } else if self.mail.open_key() != Some(&key)
                    && let Some(tx) = tx.as_deref_mut()
                {
                    // Pressed on a row: only the mail itself says how, and its question opens at
                    // its own link. So the mail opens, then asks.
                    let again = Event::RunAiAction { key: key.clone(), action: action.clone() };
                    self.send(Event::Activate(Item::Thread(key.clone())), tx);
                    self.send_when_read(key, again, tx);
                } else {
                    self.show_triage_notice(NoticeKind::Failed, "This email has no unsubscribe link.".to_owned(), tx);
                }
            }
            ActionKind::CopyCode => {
                if let Some(code) = &action.code {
                    self.dispatch_triage_event(
                        Event::Glance(SmartAct::CopyCode(key.clone(), code.clone())),
                        tx.as_deref_mut(),
                    );
                    self.mark_action_executed(key, &action.id);
                } else {
                    self.show_triage_notice(NoticeKind::Failed, NOTHING.to_owned(), tx);
                }
            }
            ActionKind::ViewAttachment => {
                if self.mail.open_key() == Some(&key) && self.mail.files_to_open().is_none() {
                    self.show_triage_notice(NoticeKind::Failed, NOTHING.to_owned(), tx);
                    return;
                }
                // Looked at, not done with: the button stays for the next look.
                self.dispatch_for_thread(key, Event::OpenFiles, tx.as_deref_mut());
            }
            ActionKind::AllowSender => {
                self.dispatch_for_thread(key.clone(), Event::Block(false), tx.as_deref_mut());
                self.mark_action_executed(key, &action.id);
            }
            ActionKind::BlockSender => {
                self.dispatch_for_thread(key.clone(), Event::Block(true), tx.as_deref_mut());
                self.mark_action_executed(key, &action.id);
            }
            ActionKind::MoveBucket => {
                if action.target_bucket.is_some() || action.target_section.is_some() {
                    let label = match (action.target_bucket, action.target_section) {
                        (Some(SidebarBucket::Home), Some(sec)) | (None, Some(sec)) => sec.label().to_owned(),
                        (Some(b), _) => b.label().to_owned(),
                        (None, None) => String::new(),
                    };
                    self.move_triage_thread(
                        key.clone(),
                        action.target_bucket,
                        action.target_section,
                        label,
                        tx.as_deref_mut(),
                    );
                    self.mark_action_executed(key, &action.id);
                } else {
                    self.show_triage_notice(NoticeKind::Failed, NOTHING.to_owned(), tx);
                }
            }
            ActionKind::Unknown => self.show_triage_notice(NoticeKind::Failed, NOTHING.to_owned(), tx),
        }
    }

    fn execute_url_action(
        &mut self,
        key: Key,
        action: &SuggestedAction,
        press: Press,
        confirmed: bool,
        mut tx: Option<&mut Tx>,
    ) {
        let Some(raw_url) = action.url.as_deref() else {
            if action.kind == ActionKind::TrackPackage
                && let Some(code) = action.code.as_deref()
            {
                self.dispatch_triage_event(
                    Event::Glance(SmartAct::Copy(code.to_owned(), "Tracking number")),
                    tx.as_deref_mut(),
                );
                self.mark_action_executed(key, &action.id);
            } else {
                self.show_triage_notice(NoticeKind::Failed, NOWHERE.to_owned(), tx);
            }
            return;
        };

        let page = self.mail.reader().page.as_ref().filter(|p| p.key == key);
        let summary = self.mail.summary(&key);
        let has_impostor = page.is_some_and(|p| p.messages.iter().any(|m| m.impostor.is_some()))
            || summary.is_some_and(|s| s.impostor.is_some());
        let expected_domain = page.and_then(|p| {
            p.messages
                .iter()
                .rev()
                .find(|m| !m.from_me)
                .and_then(|m| {
                    m.authenticated_domain.as_deref().or_else(|| {
                        m.header
                            .from
                            .address
                            .as_deref()
                            .and_then(|a| a.split_once('@').map(|(_, d)| d))
                    })
                })
        });
        // Pressed on a row, the mail isn't open: its sender is the row's.
        let expected_domain = expected_domain.or_else(|| summary.and_then(|s| s.facts.sender_address.as_deref()).and_then(|a| a.rsplit_once('@')).map(|(_, d)| d));

        let html_mismatch = self.html.check_any(raw_url).is_some_and(|c| c.mismatch);
        let force_confirm = html_mismatch || action.confirm == ConfirmationPolicy::ConfirmPopover;

        let mut verdict = verify_action_url(
            action.kind,
            raw_url,
            &action.label,
            expected_domain,
            has_impostor,
            force_confirm,
        );
        if press.on_row {
            verdict = asked_on_a_row(verdict, action.kind);
        }
        match verdict {
            UrlVerdict::Blocked { reason } => {
                self.show_triage_notice(NoticeKind::Failed, reason.to_owned(), tx);
            }
            UrlVerdict::Safe { url, .. } => self.open_page(key, action, url, tx),
            UrlVerdict::NeedsConfirm { url, domain, reasons } => {
                if confirmed {
                    self.open_page(key, action, url, tx);
                    return;
                }
                let Some(tx_ref) = tx.as_deref_mut() else {
                    // Nothing to ask with (no window): said, never opened unasked.
                    self.show_triage_notice(NoticeKind::Failed, format!("Open the email to go to {domain}."), None);
                    return;
                };
                let mut menu = PopupMenu::new();
                for (n, line) in confirm_lines(action, &domain, &reasons).into_iter().enumerate() {
                    menu = menu.item(PopupItem::new(format!("line-{n}"), line).enabled(false));
                }
                menu = menu
                    .separator()
                    .item(PopupItem::new("yes", format!("Open {domain}")))
                    .item(PopupItem::new("no", "Cancel"));
                let action_c = action.clone();
                let press_c = press.clone();
                self.mail.ai.asking = Some(press.at.clone().unwrap_or_else(|| NO_BUTTON.to_owned()));
                let place = place_of(press.at);
                let asked = std::time::Instant::now();
                tx_ref.popup_menu(menu, place, move |app: &mut App, picked, tx| {
                    app.mail.ai.asking = None;
                    if picked == Some("yes") && own_press(asked) {
                        app.show_triage_notice(NoticeKind::Info, TOO_SOON.to_owned(), Some(tx));
                    } else if picked == Some("yes") {
                        app.execute_suggested_action(
                            key.clone(),
                            &action_c,
                            press_c.clone(),
                            true,
                            Some(tx),
                        );
                    }
                });
            }
        }
    }

    /// An invitation's answer by key or from the command menu: which, to what, and one more press.
    /// `at`: the button it opens at.
    pub(super) fn ask_row_answer(&mut self, key: Key, action: SuggestedAction, at: Option<String>, tx: &mut Tx) {
        let subject = self.mail.summary(&key).map(|s| crate::words::subject(&s.facts.subject).to_string()).unwrap_or_default();
        let menu = PopupMenu::new()
            .item(PopupItem::new("ask", format!("{} this invitation?", action.label)).enabled(false))
            .item(PopupItem::new("what", subject).enabled(false))
            .separator()
            .item(PopupItem::new("yes", action.label.clone()))
            .item(PopupItem::new("no", "Cancel"));
        self.mail.ai.asking = Some(at.clone().unwrap_or_else(|| NO_BUTTON.to_owned()));
        let anchor = place_of(at);
        let asked = std::time::Instant::now();
        tx.popup_menu(menu, anchor, move |app: &mut App, picked, tx| {
            app.mail.ai.asking = None;
            if picked == Some("yes") && own_press(asked) {
                app.show_triage_notice(NoticeKind::Info, NOT_ANSWERED.to_owned(), Some(tx));
            } else if picked == Some("yes") {
                app.send(Event::RunRowAction { key: key.clone(), action: action.clone() }, tx);
            }
        });
    }

    /// Runs an action of a mail that isn't open. `at`: the button a question about it opens at.
    pub(super) fn press_on_row(&mut self, key: Key, action: &SuggestedAction, at: Option<String>, tx: &mut Tx) {
        self.execute_suggested_action(key, action, Press { on_row: true, at }, false, Some(tx));
        self.pump();
        tx.wake_at(tx.clock());
    }

    fn open_page(&mut self, key: Key, action: &SuggestedAction, url: String, tx: Option<&mut Tx>) {
        // (Where Ask proposed it, its card says so.)
        self.mail.unified_chat.mark_proposal_executed(&action.id);
        if action.id == SIGN_IN {
            // It opens the page, and the sign-in is used.
            self.dispatch_triage_event(Event::Glance(SmartAct::SignedIn(key, url)), tx);
            return;
        }
        self.run(vec![Effect::OpenUrl(url)], tx);
        self.mark_page_opened(key, action);
    }

    /// Its page was opened. A bill isn't paid by that, so Pay stays, and its row says when.
    fn mark_page_opened(&mut self, key: Key, action: &SuggestedAction) {
        if action.kind == ActionKind::PayInvoice {
            self.mail.ai.ask(AiReq::MarkExecuted { key, action_id: action.id.clone() });
        } else {
            self.mark_action_executed(key, &action.id);
        }
    }

    fn mark_action_executed(&mut self, key: Key, action_id: &str) {
        self.mail.ai.mark_action_in_flight(key.clone(), action_id.to_owned());
        self.mail.ai.ask(AiReq::MarkExecuted {
            key,
            action_id: action_id.to_owned(),
        });
    }

    fn show_triage_notice(&mut self, kind: NoticeKind, text: String, tx: Option<&mut Tx>) {
        let now = self.mail.last_now();
        let fx = self
            .mail
            .compose_notice(kind, text, None, UndoRef::None, crate::mail::NOTICE_SECS, now);
        self.run(fx, tx);
    }

    fn dispatch_triage_event(&mut self, ev: Event, tx: Option<&mut Tx>) {
        if let Some(tx) = tx {
            self.send(ev, tx);
        } else {
            self.step(ev);
        }
    }

    fn dispatch_for_thread(&mut self, key: Key, ev: Event, tx: Option<&mut Tx>) {
        if let Some(tx) = tx {
            if self.mail.open_key() != Some(&key) {
                self.send(Event::Activate(Item::Thread(key.clone())), tx);
                self.send_when_read(key, ev, tx);
            } else {
                self.send(ev, tx);
            }
        } else {
            self.step(ev);
        }
    }
}

/// The follow-up a person starts from, about the conversation's subject when it says something.
fn followup_text(first_name: Option<&str>, raw_subject: &str) -> String {
    let topic = crate::parts::rows::strip_re_fwd(raw_subject.trim());
    let greeting = match first_name {
        Some(name) => format!("Hi {name},"),
        None => "Hi there,".to_owned(),
    };
    if topic.len() >= 4 && !topic.eq_ignore_ascii_case("(no subject)") {
        format!("{greeting}\n\nJust following up on {topic} — let me know if you need anything from my end.")
    } else {
        format!("{greeting}\n\nJust checking in on my last note — let me know when you have a chance to take a look.")
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    thread_local! {
        /// Whether a yes counts as the press that asked, where a test says so: how long a question has
        /// been up depends on how busy the computer is.
        pub(crate) static OWN: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
    }

    #[test]
    fn a_followup_names_a_subject_that_starts_with_any_character() {
        for subject in ["Café on Friday", "Idées pour Noël", "Très bien", "It’s here", "You’re in", "Für dich", "Año nuevo", "会議 Friday", "회의 일정", "👍 thanks", "r\u{212a}: x"] {
            for sent in [subject.to_owned(), format!("Re: {subject}"), format!(" fwd: RE: {subject}")] {
                assert_eq!(followup_text(Some("Ann"), &sent), format!("Hi Ann,\n\nJust following up on {subject} — let me know if you need anything from my end."));
            }
        }
        assert!(followup_text(None, "Re: (no subject)").starts_with("Hi there,\n\nJust checking in"));
        assert!(followup_text(None, "").starts_with("Hi there,\n\nJust checking in"));
    }

    #[test]
    fn a_payment_names_the_real_site_and_every_doubt_first() {
        let pay = SuggestedAction::new("a", ActionKind::PayInvoice, inbox_api::ActionSlot::RowPrimary, "Pay $3,420");
        let ask = |url: &str, sender: &str| match verify_action_url(ActionKind::PayInvoice, url, &pay.label, Some(sender), false, true) {
            UrlVerdict::NeedsConfirm { domain, reasons, .. } => confirm_lines(&pay, &domain, &reasons),
            other => panic!("a payment is always asked about: {other:?}"),
        };
        assert_eq!(ask("https://pay.stratus.com/inv/1", "billing.stratus.com"), ["Pay $3,420 on stratus.com?"]);
        assert_eq!(ask("https://checkout.stripe.com/i/1", "stratus.com"), ["Pay $3,420 on stripe.com?", "A payment service many companies use."]);
        assert_eq!(ask("https://stratus-pay.net/inv/1", "stratus.com"), ["Pay $3,420 on stratus-pay.net?", "This isn't the sender's own site."]);
        // Anything else is asked about in the link's own words, on the site it really goes to.
        let mut confirm = SuggestedAction::new("b", ActionKind::OpenLink, inbox_api::ActionSlot::RowPrimary, "Confirm");
        confirm.detail = Some("Opens \u{201c}Confirm your appointment\u{201d} on www.clinic.com".into());
        assert_eq!(confirm_lines(&confirm, "clinic.com", &[]), ["Open \u{201c}Confirm your appointment\u{201d} on clinic.com?"]);
        // Mail that fails the scam check is never paid from here.
        assert!(matches!(verify_action_url(ActionKind::PayInvoice, "https://stratus.com/i", "Pay", Some("stratus.com"), true, true), UrlVerdict::Blocked { .. }));
    }

    /// Every kind there is: a new one doesn't compile until it's here.
    pub(crate) const KINDS: [ActionKind; 21] = {
        use ActionKind::*;
        const fn known(k: ActionKind) {
            match k {
                QuickReply | AiDraftReply | ReplyAll | Archive | Snooze | FollowUp | OpenLink | TrackPackage | PayInvoice | RsvpAccept | RsvpDecline | RsvpMaybe | AddToCalendar | Unsubscribe | CopyCode | ViewAttachment | ReviewDoc | AllowSender | BlockSender | MoveBucket | Unknown => {}
            }
        }
        known(Unknown);
        [QuickReply, AiDraftReply, ReplyAll, Archive, Snooze, FollowUp, OpenLink, TrackPackage, PayInvoice, RsvpAccept, RsvpDecline, RsvpMaybe, AddToCalendar, Unsubscribe, CopyCode, ViewAttachment, ReviewDoc, AllowSender, BlockSender, MoveBucket, Unknown]
    };

    #[test]
    fn on_a_row_every_page_is_asked_about_but_a_known_carriers() {
        let on_row = |kind: ActionKind, url: &str, sender: &str| asked_on_a_row(verify_action_url(kind, url, "Go on", Some(sender), false, false), kind);
        for kind in KINDS {
            // A stranger's mail, to the stranger's own site: nothing about it looks wrong.
            assert!(matches!(on_row(kind, "https://account.evil.com/sign", "evil.com"), UrlVerdict::NeedsConfirm { domain, .. } if domain == "evil.com"), "{kind:?}");
            let carrier = on_row(kind, "https://www.ups.com/track?num=1Z", "ups.com");
            assert_eq!(matches!(carrier, UrlVerdict::Safe { .. }), kind == ActionKind::TrackPackage, "{kind:?}: {carrier:?}");
        }
        // What the mail calls itself makes no carrier of it.
        assert!(matches!(on_row(ActionKind::TrackPackage, "https://ups.com.parcels.net/track", "parcels.net"), UrlVerdict::NeedsConfirm { .. }));
    }

    #[test]
    fn verify_action_url_enforces_https_userinfo_ip_and_payment_policies() {
        // Aligned link auto-executes.
        assert_eq!(
            verify_action_url(
                ActionKind::OpenLink,
                "https://docs.acme.com/review/123",
                "Review",
                Some("acme.com"),
                false,
                false,
            ),
            UrlVerdict::Safe {
                url: "https://docs.acme.com/review/123".into(),
                domain: "acme.com".into(),
            }
        );

        // PayInvoice always requires confirmation even on trusted stripe.com.
        assert!(matches!(
            verify_action_url(
                ActionKind::PayInvoice,
                "https://checkout.stripe.com/c/pay/cs_123",
                "Pay $42.10",
                Some("acme.com"),
                false,
                false,
            ),
            UrlVerdict::NeedsConfirm { domain, .. } if domain == "stripe.com"
        ));

        // Shortener on PayInvoice is hard-blocked.
        assert!(matches!(
            verify_action_url(
                ActionKind::PayInvoice,
                "https://bit.ly/pay-now",
                "Pay",
                Some("acme.com"),
                false,
                false,
            ),
            UrlVerdict::Blocked { .. }
        ));

        // Credentials in authority are hard-blocked even inside tracker redirectors.
        assert!(matches!(
            verify_action_url(
                ActionKind::OpenLink,
                "https://bank.com@evil.test/login",
                "Sign in",
                Some("bank.com"),
                false,
                false,
            ),
            UrlVerdict::Blocked { .. }
        ));

        // Unwrapped Google redirector still flags mismatch against anchor text.
        assert!(matches!(
            verify_action_url(
                ActionKind::OpenLink,
                "https://www.google.com/url?q=https%3A%2F%2Fevil.test%2Flogin",
                "https://bank.com/login",
                Some("bank.com"),
                false,
                false,
            ),
            UrlVerdict::NeedsConfirm { domain, .. } if domain == "evil.test"
        ));

        // Impostor blocks PayInvoice / TrackPackage unconditionally.
        assert!(matches!(
            verify_action_url(
                ActionKind::TrackPackage,
                "https://www.ups.com/track?num=1Z",
                "Track UPS",
                Some("ups.com"),
                true,
                false,
            ),
            UrlVerdict::Blocked { .. }
        ));
    }
}
