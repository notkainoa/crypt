//! The choices a person's devices share, as a paired phone reads and changes them. The service keeps
//! them with the desktop app's own (`desktop-preferences.json`), which follows every change. What a
//! phone may change is this list and nothing else: a field that isn't here is refused, and the whole
//! change with it.

use std::collections::BTreeMap;

use inbox_core::{QuietHours, Snippet};
use serde::{Deserialize, Serialize};

/// How the inbox is laid out. (The desktop keeps it in two: bundles hide the tabs.)
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InboxLayout {
    Tabs,
    Bundles,
    List,
}

/// All of them, as they are now (`Command::SharedChoices`); one never changed has its usual value.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SharedChoices {
    pub inbox_layout: InboxLayout,
    /// Expired sign-in codes and links are marked done.
    pub auto_archive_signin_codes: bool,
    pub morning_brief: bool,
    /// A short summary in place of a row's subject.
    pub ai_row_summaries: bool,
    /// What a mail asks for, as buttons on its row.
    pub ai_row_actions: bool,
    /// Pictures in mail load by themselves.
    pub auto_images: bool,
    pub quiet_hours: QuietHours,
    /// Address, in small letters, to the text of its signature.
    pub signatures: BTreeMap<String, String>,
    pub snippets: Vec<Snippet>,
}

/// One saved reply set (`text`), or removed (`text` null), by its name. Never the whole list: a phone
/// with an old one would wipe out what was written on the Mac since.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SnippetChange {
    pub name: String,
    /// (Has to be there: left out by mistake, it would remove one.)
    #[serde(deserialize_with = "Option::deserialize")]
    pub text: Option<String>,
}

/// What `Command::ChangeSharedChoices` changes: only what is here.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SharedChanges {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inbox_layout: Option<InboxLayout>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_archive_signin_codes: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub morning_brief: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ai_row_summaries: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ai_row_actions: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_images: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quiet_hours: Option<QuietHours>,
    /// Only the addresses that change; the others stay.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub signatures: BTreeMap<String, String>,
    /// In their order; a renamed one is a removal and a new one.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub snippets: Vec<SnippetChange>,
}
