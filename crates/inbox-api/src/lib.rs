//! The engine's public API as types alone: what a client asks (Command), what it hears (Answer,
//! Event, Notice, Fault) and everything inside them, with serde, for native and wasm. The engine
//! (inbox-engine) re-exports all of it; the service and its clients speak it (`wire`).
//!
//! Text the engine keeps as `&'static str` (reasons, section names) stays so: what another
//! process says is kept once (inbox_domain::statics). Bytes travel as base64. A password typed in
//! a client travels as a string and is never in a Debug.
mod accounts;
pub mod adaptive;
mod answer;
pub mod bytes;
pub mod choices;
mod command;
pub mod connect;
pub mod drafts;
mod fault;
pub mod feedback;
pub mod followup;
pub mod quiet;
pub mod know;
mod files;
pub mod fold;
mod list;
pub mod mail;
pub mod mesh;
mod profile;
pub mod provider;
pub mod providers;
mod reader;
pub mod state;
pub mod triage;
pub mod wire;
pub mod reading;
pub mod rules;
pub use accounts::*;
pub use adaptive::*;
pub use answer::*;
pub use command::*;
pub use fault::*;
pub use files::*;
pub use fold::*;
pub use inbox_core::model::MailboxId;
pub use inbox_core::program;
pub use inbox_core::{LocalClock, MailScope, PresetId, Route, Tab};
pub use inbox_mail::{links, trackers};
/// When an event is over: one rule for the app and the engine.
pub use inbox_mail::invite::{Point as EventPoint, over_ms as event_over_ms};
/// Round 12: an answer to an invitation (Accepted, Tentative, Declined).
pub use inbox_mail::invite::Partstat as InvitationAnswer;
pub use inbox_mail::{AttachState, Draft, DraftAttachment, DraftServer, Fields as DraftFields, Mode as ComposeMode, TOO_LONG};
pub use inbox_source::{FailureKind, PASSWORD_IS_FINE, PASSWORD_UNREAD, ProviderFailure, SendFailure};
pub use inbox_source::{lab_var, lab_var_os};
pub use list::*;
/// The largest attachment the engine fetches, in decoded bytes (64 MiB). `FileInfo.too_large`
/// says which parts are over it.
pub use mail::ATTACHMENT_LIMIT;
pub use mail::{
    AccountInfo, ActionFailure, BoxBackfill, BoxInfo, Card, Count, DraftRow, Edit, FILE_LIMIT as OUTGOING_FILE_LIMIT, FILES_PER_DRAFT, Header, HtmlBody, IdentityFact, ImageSender, InlineImage, Job as MailReceipt, MailAction, Outgoing,
    OutgoingChange, PartMeta, PersonHit, Problem as UnreadableMessage, SNOOZE_LABEL, Snooze, Unsubscribe, UnsubscribeMail, WriteRights,
};
pub use profile::*;
pub use provider::{AppPassword, ClientProblem as GoogleClientProblem, Discovery, DiscoverySource, GOOGLE_APP_PASSWORDS, GOOGLE_SIGN_IN_VAR, ProviderKind, Security, ServerSetting, SignIn, Tls, UsernameForm, google_sign_in_offered};
pub use reader::*;
pub use reading::*;
/// Aplos: triage, summaries, suggested actions, AI chat and AI settings.
pub use triage::*;
/// Requests one client may have waiting: one more is refused (Fault::Full).
pub const MAX_REQUESTS: usize = 16;
