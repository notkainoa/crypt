//! Suggested action execution handlers, safe URL verification, and AI draft insertion for
//! Aplos triage actions.
//!
//! Designed as a submodule of `app.rs` (`mod triage_actions;` wired by Wave C) mirroring
//! `app/chips.rs`, `app/write.rs`, and `app/followup.rs`.

use inbox_api::{
    ActionKind, ConfirmationPolicy, DraftTone, HomeSection, Key, KeySource, RecentSearchItem, SidebarBucket, SuggestedAction, TriageFeedback,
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
        reasons.push("Confirm the payment domain before continuing.");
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
        reasons.push("Destination domain differs from the sender's domain.");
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
            self.execute_suggested_action(key, &action, anchor, false, tx.as_deref_mut());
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

    /// Resolves a short, calm sender display label for a conversation (for the "Always file [Sender] here" toast).
    fn short_sender_label(&self, key: &Key) -> Option<String> {
        let raw = self
            .mail
            .summary(key)
            .map(|s| crate::parts::rows::who(s).0)
            .filter(|w| !w.trim().is_empty() && !w.eq_ignore_ascii_case("me"))
            .or_else(|| {
                self.mail
                    .reader()
                    .page
                    .as_ref()
                    .filter(|p| p.key == *key)
                    .and_then(|p| p.messages.iter().rev().find(|m| !m.from_me))
                    .map(|m| {
                        let name = m.header.from.name.trim();
                        if !name.is_empty() {
                            crate::parts::rows::without_relay(name).to_owned()
                        } else {
                            m.header
                                .from
                                .address
                                .as_deref()
                                .map(crate::parts::rows::short_address)
                                .unwrap_or_default()
                        }
                    })
                    .filter(|w| !w.trim().is_empty())
            })?;
        let trimmed = raw.trim();
        let short = if trimmed.chars().count() <= 18 {
            trimmed.to_owned()
        } else {
            format!("{}…", trimmed.chars().take(17).collect::<String>().trim_end())
        };
        Some(short)
    }

    /// Manually moves a conversation to an Aplos bucket or Home section (`remember_sender: false`)
    /// and surfaces a calm toast with a 1-click **"Always file [Sender] here"** action button.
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
        let dest = if !label.trim().is_empty() {
            label
        } else {
            match (bucket, section) {
                (Some(SidebarBucket::Home), Some(sec)) | (None, Some(sec)) => sec.label().to_owned(),
                (Some(b), _) => b.label().to_owned(),
                (None, None) => return,
            }
        };
        self.mail.ai.ask(AiReq::Feedback(TriageFeedback {
            thread_key: key.clone(),
            bucket,
            section,
            treatment: None,
            remember_sender: false,
        }));
        let now = tx.as_deref().map_or_else(|| self.mail.last_now(), |t| t.clock());
        let undo = match self.short_sender_label(&key) {
            Some(sender) => UndoRef::AlwaysFile {
                key,
                bucket,
                section,
                sender,
                label: dest.clone(),
            },
            None => UndoRef::None,
        };
        let fx = self.mail.compose_notice(
            NoticeKind::Moved,
            format!("Moved to {dest}"),
            None,
            undo,
            crate::mail::NOTICE_SECS,
            now,
        );
        self.run(fx, tx.as_deref_mut());
    }

    /// Persists a permanent sender routing rule (`remember_sender: true`) and refreshes Settings › AI rules.
    pub(super) fn always_file_sender(
        &mut self,
        key: Key,
        bucket: Option<SidebarBucket>,
        section: Option<HomeSection>,
        label: String,
        mut tx: Option<&mut Tx>,
    ) {
        let sender = self
            .short_sender_label(&key)
            .unwrap_or_else(|| "this sender".to_owned());
        self.mail.ai.ask(AiReq::Feedback(TriageFeedback {
            thread_key: key,
            bucket,
            section,
            treatment: None,
            remember_sender: true,
        }));
        self.mail.ai.ask(AiReq::ListRules);
        let now = tx.as_deref().map_or_else(|| self.mail.last_now(), |t| t.clock());
        let dest = if !label.trim().is_empty() {
            label
        } else {
            match (bucket, section) {
                (Some(SidebarBucket::Home), Some(sec)) | (None, Some(sec)) => sec.label().to_owned(),
                (Some(b), _) => b.label().to_owned(),
                (None, None) => "here".to_owned(),
            }
        };
        let fx = self.mail.compose_notice(
            NoticeKind::Info,
            format!("Always filing {sender} in {dest}"),
            None,
            UndoRef::None,
            4.0,
            now,
        );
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
        let mut topic = raw_subject.trim();
        loop {
            let trimmed = topic.trim_start();
            if trimmed.len() >= 3 && trimmed[..3].eq_ignore_ascii_case("re:") {
                topic = &trimmed[3..];
            } else if trimmed.len() >= 4 && trimmed[..4].eq_ignore_ascii_case("fwd:") {
                topic = &trimmed[4..];
            } else if trimmed.len() >= 3 && trimmed[..3].eq_ignore_ascii_case("fw:") {
                topic = &trimmed[3..];
            } else {
                topic = trimmed;
                break;
            }
        }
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
                "Type a few rough notes first, then press ⌘J.".to_owned(),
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
                    "Draft ready, but you edited the text — press ⌘J to rewrite.".to_owned(),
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
            let msg = match problem {
                "notConfigured" => "Configure an AI provider in Settings to write from notes.",
                "budget" => "Daily AI token budget reached.",
                "rateLimited" => "Rate limited by AI provider. Try again in a moment.",
                _ => "Couldn't write from notes right now.",
            };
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
        anchor: String,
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
                self.dispatch_for_thread(key.clone(), Event::OpenReply, tx.as_deref_mut());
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
                self.dispatch_for_thread(key.clone(), Event::OpenReply, tx.as_deref_mut());
                if is_follow_up && self.demo_ai_unconfigured() {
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
                self.dispatch_triage_event(Event::ArchiveItem(Item::Thread(key.clone())), tx.as_deref_mut());
                self.mark_action_executed(key, &action.id);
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
                    self.dispatch_for_thread(key.clone(), Event::OpenReply, tx.as_deref_mut());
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
                    } else if self.demo_ai_unconfigured() {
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
                self.execute_url_action(key, action, anchor, confirmed, tx);
            }
            ActionKind::RsvpAccept | ActionKind::RsvpDecline | ActionKind::RsvpMaybe => {
                let answer = match action.kind {
                    ActionKind::RsvpAccept => Partstat::Accepted,
                    ActionKind::RsvpDecline => Partstat::Declined,
                    _ => Partstat::Tentative,
                };
                self.dispatch_for_thread(
                    key.clone(),
                    Event::AnswerInvitationAt(answer),
                    tx.as_deref_mut(),
                );
                self.mark_action_executed(key, &action.id);
            }
            ActionKind::AddToCalendar => {
                if action.url.is_some() {
                    self.execute_url_action(key, action, anchor, confirmed, tx);
                } else if let Some(detail) = action.detail.clone() {
                    self.run(vec![Effect::Copy(detail)], tx.as_deref_mut());
                    self.show_triage_notice(
                        NoticeKind::Info,
                        "Event details copied".to_owned(),
                        tx.as_deref_mut(),
                    );
                    self.mark_action_executed(key, &action.id);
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
                    self.execute_url_action(key, action, anchor, confirmed, tx);
                }
            }
            ActionKind::CopyCode => {
                if let Some(code) = &action.code {
                    self.dispatch_triage_event(
                        Event::Glance(SmartAct::CopyCode(key.clone(), code.clone())),
                        tx.as_deref_mut(),
                    );
                    self.mark_action_executed(key, &action.id);
                }
            }
            ActionKind::ViewAttachment => {
                self.dispatch_for_thread(key.clone(), Event::OpenFiles, tx.as_deref_mut());
                self.mark_action_executed(key, &action.id);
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
                }
            }
            ActionKind::Unknown => {}
        }
    }

    fn execute_url_action(
        &mut self,
        key: Key,
        action: &SuggestedAction,
        anchor: String,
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

        let html_mismatch = self.html.check_any(raw_url).is_some_and(|c| c.mismatch);
        let force_confirm = html_mismatch || action.confirm == ConfirmationPolicy::ConfirmPopover;

        match verify_action_url(
            action.kind,
            raw_url,
            &action.label,
            expected_domain,
            has_impostor,
            force_confirm,
        ) {
            UrlVerdict::Blocked { reason } => {
                self.show_triage_notice(NoticeKind::Failed, reason.to_owned(), tx);
            }
            UrlVerdict::Safe { url, .. } => {
                self.run(vec![Effect::OpenUrl(url)], tx);
                self.mark_action_executed(key, &action.id);
            }
            UrlVerdict::NeedsConfirm { url, domain, reasons } => {
                if confirmed {
                    self.run(vec![Effect::OpenUrl(url)], tx);
                    self.mark_action_executed(key, &action.id);
                    return;
                }
                let Some(tx_ref) = tx.as_deref_mut() else {
                    return;
                };
                let title = if action.kind == ActionKind::PayInvoice {
                    action
                        .detail
                        .clone()
                        .unwrap_or_else(|| format!("Open {domain} to pay?"))
                } else {
                    format!("Open {domain} in browser?")
                };
                let mut menu = PopupMenu::new().item(PopupItem::new("title", title).enabled(false));
                if let Some(why) = reasons.first() {
                    menu = menu.item(PopupItem::new("why", *why).enabled(false));
                }
                menu = menu
                    .separator()
                    .item(PopupItem::new("yes", format!("Open {domain}")))
                    .item(PopupItem::new("no", "Cancel"));
                let action_c = action.clone();
                let anchor_c = anchor.clone();
                tx_ref.popup_menu(menu, anchor, move |app: &mut App, picked, tx| {
                    if picked == Some("yes") {
                        app.execute_suggested_action(
                            key.clone(),
                            &action_c,
                            anchor_c.clone(),
                            true,
                            Some(tx),
                        );
                    }
                });
            }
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

#[cfg(test)]
mod tests {
    use super::*;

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
