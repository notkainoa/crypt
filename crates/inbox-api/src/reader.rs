//! Reading: messages, files, invitations, and the progress of what is under way.
use crate::{DraftServer, Fault, Header, Key};
use std::path::PathBuf;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ContentState {
    NotLoaded,
    Loading,
    Loaded,
    Failed(Fault),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum UnsubscribeHow {
    OneClick,
    Mail,
    /// The list has only a page: the OpenCode server's agent opens it in a browser and finishes it.
    Agent,
}
/// Round 12: one invitation a message carries, with its start and end in the person's local
/// time ("2026-12-03 09:30"; the original zone is in invitation.start.zone).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct InvitationFacts {
    pub invitation: inbox_mail::invite::Invitation,
    pub local_start: Option<String>,
    pub local_end: Option<String>,
    /// Round 13: the person's answer, kept (it lasts across restarts); None before one.
    pub answer: Option<KeptAnswer>,
    /// Which date of a series this is, "" for the event itself. `RespondInvitation` wants it back:
    /// a series and its moved dates share one uid.
    #[serde(default)]
    pub instance: String,
    /// A newer email calls it off or asks anew for it: this one can't be answered.
    #[serde(default)]
    pub replaced: bool,
}
/// Round 13: an invitation's answer as kept: what, when, the SEQUENCE it answered, the reply
/// while it is still held (DiscardHeldSend takes it back), and for a later version of the
/// invitation whether it stands (only its words changed) or wants a new answer (changed:
/// "time", "place").
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeptAnswer {
    pub answer: inbox_mail::invite::Partstat,
    pub at_ms: i64,
    pub sequence: i64,
    pub held: Option<i64>,
    pub stands: bool,
    #[serde(with = "inbox_domain::statics::vec")]
    pub changed: Vec<inbox_domain::statics::Text>,
}
/// Stored RFC message metadata. None for headers not retained by older profiles.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct MessageHeaders {
    pub message_id_header: Option<String>,
    pub reply_to: Vec<String>,
    pub list_unsubscribe: Option<String>,
    pub delivered_to: Option<Vec<String>>,
    /// The message's own subject, where it's kept: a reply can change it.
    #[serde(default)]
    pub subject: Option<String>,
    /// The person wrote it and hasn't sent it: a draft of another program's, among the conversation's mail.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unsent: bool,
}
/// What the reader can show of a message's text, on or offline.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TextState {
    /// The display text is here (`header.text`).
    Here,
    /// The message has text that is not downloaded yet: show `header.preview` and offer to
    /// fetch it (offline: say so). `parts_known` is false while even its parts (attachments)
    /// are unknown (Gmail mail synced as metadata only).
    NotFetched { parts_known: bool },
    /// The message has no text part at all (only attachments, or empty).
    NoText,
}
/// A message's text shown only in part.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextCut {
    /// Pass to Attachment or SaveAttachment to fetch the whole text to a file.
    pub part: String,
    pub shown_bytes: u64,
    /// The part's declared size (for IMAP the encoded size).
    pub total_bytes: u64,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ReaderMessage {
    /// The text is only the message's beginning (its text part is over the reader's 8 MB
    /// limit: a 50 MB log). Say so beside it and offer the whole text as a file.
    pub text_cut: Option<TextCut>,
    /// The sender's name exactly as the message gave it (`header.from.name`, and the To and
    /// Cc names, are cleaned: stray quotes and "'Name' via List" quoting dropped).
    pub from_raw: String,
    #[serde(default)]
    pub headers: MessageHeaders,
    pub text: TextState,
    pub from_me: bool,
    pub header: Header,
    pub content: ContentState,
    /// schema.org facts in the message's HTML (round 7), inert: read at ingest or by the idle
    /// pass, never followed. Empty until its HTML is here and read.
    pub markup: Vec<Markup>,
    /// The registrable domain that authenticated the message (the receiving server's own
    /// Authentication-Results: DMARC, else aligned DKIM, else aligned SPF). Gmail: Google's
    /// mx.google.com line. IMAP: the server's line when its authserv-id is under the server's
    /// own domain. None: not said, not aligned, or mail synced before round 7.
    pub authenticated_domain: Option<String>,
    /// Round 24: the message looks like someone it isn't (the impostor guard). None for nearly
    /// all mail, on purpose.
    #[serde(default)]
    pub impostor: Option<Impostor>,
    /// Its sign-in code, to copy (`SignInFacts::code_to_copy`): never read from a part of it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code_to_copy: Option<String>,
}
/// Why a message looks like an impersonation (round 24), read on the server from the people the
/// person writes to and what authenticated the message. Rare on purpose: a false alarm on
/// honest mail teaches people to ignore the line.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Impostor {
    /// The sender's name is someone the person writes to, at another address; `usual` is the
    /// address the person last wrote to them at. `asks`: whether it wants money (`Some(true)`),
    /// a password or a sign-in (`Some(false)`), or neither. With neither it is most often that
    /// person on another address of theirs: worth a line in the reader, not a warning in a list.
    Name {
        usual: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        asks: Option<bool>,
    },
    /// The sender's domain looks like `like` (a domain the person writes to, one of their own,
    /// or a well-known one) without being it.
    Lookalike { domain: String, like: String },
    /// Nothing authenticated it as coming from `domain`, the person has never written to the
    /// sender, and it asks for money (`money`) or for a password or a sign-in (`!money`).
    Unverified { domain: String, money: bool },
}

/// What a warning calls a sender: a person by their first name, and by the whole of it where the
/// first word says too little ("Dr. Weber", "J. Weber", "The Alder Clinic", "St. Mary's School").
/// None when there's only an address. Cut where it's long, so what the mail asks for keeps its room.
fn called(who: &str) -> Option<String> {
    const ROOM: usize = 24;
    let is = |w: &str, words: &[&str]| words.contains(&w.trim_end_matches('.').to_lowercase().as_str());
    let who = who.trim();
    if who.is_empty() || who.contains('@') {
        return None;
    }
    // A directory writes "Ruiz, Ana"; a company or a degree has a comma of its own.
    let (name, turned) = match who.split_once(',') {
        Some((name, end)) if is(end.trim(), &["inc", "llc", "ltd", "co", "corp", "gmbh", "phd", "md", "jr", "sr", "esq", "ii", "iii"]) => (name, false),
        Some((_, given)) if !given.trim().is_empty() => (given, true),
        Some((name, _)) => (name, false),
        None => (who, false),
    };
    let words: Vec<&str> = name.split_whitespace().collect();
    let titles = words.iter().take_while(|w| is(w, &["dr", "mr", "mrs", "ms", "mx", "prof", "sir"])).count();
    let first = words.get(titles).copied().unwrap_or("");
    let little = first.chars().count() < 2 || first.ends_with('.') || first.ends_with("'s") || first.ends_with("’s") || first.eq_ignore_ascii_case("the");
    let family = titles > 0 && !turned && words.len() == titles + 1;
    let name = if little || family { who } else { first };
    Some(if name.chars().count() > ROOM { format!("{}…", name.chars().take(ROOM - 1).collect::<String>().trim_end()) } else { name.to_owned() })
}

impl Impostor {
    /// Sure enough to warn about in a list, before the mail is opened: a look-alike domain, or a
    /// known name on a new address that wants money or a password. `Unverified` isn't: a small
    /// shop's or a club's honest server often signs nothing, so it stays a line in the reader.
    pub fn warns(&self) -> bool {
        matches!(self, Impostor::Lookalike { .. } | Impostor::Name { asks: Some(_), .. })
    }

    /// The warning a row carries (`Summary.warning`), of a sender the row names `who`: what's
    /// wrong, then what it wants. None where it isn't sure enough to warn (`warns`).
    pub fn warning(&self, who: &str) -> Option<String> {
        match self {
            Impostor::Name { asks: Some(money), .. } => {
                let whose = called(who).map_or_else(|| "their".to_owned(), |name| format!("{name}'s"));
                Some(format!("Not {whose} usual address, asks for {}", if *money { "money" } else { "a password" }))
            }
            Impostor::Lookalike { like, .. } => Some(format!("Pretends to be {like}")),
            Impostor::Name { asks: None, .. } | Impostor::Unverified { .. } => None,
        }
    }
}
/// One schema.org fact: a type kept (ViewAction, TrackAction, ConfirmAction, SaveAction, Order,
/// ParcelDelivery, FlightReservation, EventReservation, Invoice), the sender's name for it, its
/// target (https, port 443, a public host name, else None) and the target's registrable domain.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Markup {
    pub kind: String,
    pub name: Option<String>,
    pub target: Option<String>,
    pub domain: Option<String>,
    /// The target's domain is the authenticated domain (Some(true)), isn't (Some(false)), or
    /// either is unknown (None). Only Some(true) may ever be offered as a link.
    pub sender_match: Option<bool>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ReaderPage {
    /// ReaderTail / ReaderEarlier: the cursor for the messages before this page (pass it to
    /// ReaderEarlier), None when this page starts the conversation. Reader leaves it None.
    pub earlier: Option<String>,
    pub failure: Option<Fault>,
    pub failed: usize,
    pub ready: usize,
    pub start: Option<String>,
    pub focus: Option<String>,
    pub key: Key,
    pub title: String,
    pub revision: u64,
    pub total: usize,
    pub messages: Vec<ReaderMessage>,
    pub next: Option<String>,
    /// Aplos: the conversation's full triage (summary, reader actions, quick replies); None
    /// before triage has anything for it, and from an engine without Aplos.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub triage: Option<crate::triage::ThreadTriage>,
}
/// An attachment's bytes, fetched once into the profile's cache (opened offline after that).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AttachmentFile {
    /// Safe file name (the sender's, cleaned, else made from the type).
    pub name: String,
    /// The declared type.
    pub mime: String,
    /// The type the bytes say, when the declared one is generic or wrong.
    pub detected: Option<String>,
    pub bytes: u64,
    /// The cached copy, read-only for the host: copy or hand it to the system to open; the
    /// engine never opens or runs it.
    pub path: PathBuf,
    /// Where SaveAttachment wrote it.
    pub saved_to: Option<PathBuf>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TransferStage {
    Fetching,
    /// Already in the cache: no network.
    Cached,
    Done,
    Failed,
}
/// Progress of an Attachment or SaveAttachment request. Subscribe before submitting and match
/// `request`.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TransferProgress {
    pub request: u64,
    pub received: u64,
    pub total: Option<u64>,
    pub stage: TransferStage,
}
/// Which version a ResolveDraft keeps. (The other way, "Open the other", is ContinueDraft on the
/// server's version, listed in Drafts as a provider draft while the conflict lasts.)
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum DraftKeep {
    /// This Mac's: saved over the server's copy (or as a new one when it was deleted elsewhere).
    Local,
}
/// A draft's place on the server changed (Engine::subscribe_drafts): Saved, Waiting, a conflict…
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DraftChange {
    pub id: String,
    pub account: String,
    pub server: DraftServer,
    /// On a conflict (round 11): the other version's message (an entry of the account), to
    /// open it without searching. Sent from elsewhere: the draft that has what was written here
    /// past what was sent.
    pub other: Option<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CheckProgress {
    pub request: u64,
    pub action_id: Option<i64>,
    pub state: String,
}

#[cfg(test)]
mod impostor_tests {
    use super::Impostor;

    #[test]
    fn a_rows_warning_says_whats_wrong_then_what_it_wants() {
        let name = |asks| Impostor::Name { usual: "ana@postbox.example".into(), asks };
        assert_eq!(name(Some(true)).warning("Ana Ruiz").as_deref(), Some("Not Ana's usual address, asks for money"));
        assert_eq!(name(Some(false)).warning("ana@quickpost.example").as_deref(), Some("Not their usual address, asks for a password"));
        for (who, whose) in [
            ("Ruiz, Ana", "Ana's"),
            ("Weber, Dr. Ana", "Ana's"),
            ("Dr. Weber", "Dr. Weber's"),
            ("Dr. Ana Weber", "Ana's"),
            ("J. Weber", "J. Weber's"),
            ("J Weber", "J Weber's"),
            ("Ruiz, A.", "Ruiz, A.'s"),
            ("The Alder Clinic", "The Alder Clinic's"),
            ("St. Mary's School", "St. Mary's School's"),
            ("Ana's Bakery", "Ana's Bakery's"),
            ("Ana Ruiz, PhD", "Ana's"),
            ("Alder, Inc.", "Alder's"),
            ("The Northern Alder Clinic of Rainier City", "The Northern Alder Clin…'s"),
            ("Ana", "Ana's"),
            ("  ", "their"),
        ] {
            assert_eq!(name(Some(true)).warning(who), Some(format!("Not {whose} usual address, asks for money")));
        }
        let like = Impostor::Lookalike { domain: "p0stbox.example".into(), like: "postbox.example".into() };
        assert_eq!(like.warning("Postbox").as_deref(), Some("Pretends to be postbox.example"));
        // A friend on a new address who asks for nothing, and a small shop's unsigned mail.
        let unsigned = Impostor::Unverified { domain: "shop.example".into(), money: true };
        for quiet in [name(None), unsigned] {
            assert!(!quiet.warns() && quiet.warning("Ana Ruiz").is_none());
        }
    }
}
