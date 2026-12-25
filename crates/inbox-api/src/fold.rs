//! Folding a low-priority list by who sent it: one row a sender, opening in place.
use crate::{Count, Key};
use serde::{Deserialize, Serialize};

/// The `Row::Member` stack every conversation under an open sender's row is in.
pub const FOLD_STACK: &str = "sender";

/// How a list is asked to fold (`ViewQuery::fold`). Only low-priority lists do: Updates,
/// Newsletters and Everything Else; the engine leaves every other list as it is.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fold {
    /// Senders (`SenderFold::id`) whose conversations show under their row.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub open: Vec<String>,
    /// Senders the person never wants folded.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub never: Vec<String>,
}

/// When something in a mail is still to come, or to be settled (`inbox_engine::ahead`): the soonest
/// first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Ahead {
    /// On this day (days since 1970-01-01).
    Day(i64),
    /// A bill, or anything else that is due, on this day: it may have passed. It stands until a mail
    /// says it's paid.
    Due(i64),
    /// A bill that names no day.
    ToPay,
    /// On a day nobody can name: a parcel on its way, "03/01/2027".
    Coming,
}

impl Ahead {
    fn order(self) -> (i64, u8) {
        match self {
            Self::Due(day) => (day, 0),
            Self::Day(day) => (day, 1),
            Self::ToPay => (i64::MAX, 0),
            Self::Coming => (i64::MAX, 1),
        }
    }
}
impl Ord for Ahead {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.order().cmp(&other.order())
    }
}
impl PartialOrd for Ahead {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

/// A mail with something still to come, as its sender's closed row shows it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Coming {
    pub when: Ahead,
    pub subject: String,
    pub preview: String,
}

/// One conversation behind a sender's row.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FoldMember {
    pub key: Key,
    pub unread: bool,
    /// Something in it is still to come: it stands first, and what is done to all of them leaves it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ahead: Option<Box<Coming>>,
}

/// A sender's conversations as one row.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SenderFold {
    /// The same for the same sender from one list to the next: `co:` and a company's domain,
    /// `nm:` a domain and the name used there, or `ad:` one address.
    pub id: String,
    pub name: String,
    /// The addresses it gathers, the most recent first (at most 8).
    pub addresses: Vec<String>,
    pub count: Count,
    /// Its newest conversation's date, subject and start.
    pub newest: i64,
    pub subject: String,
    pub preview: String,
    /// Every conversation behind the row: those with something still to come, the soonest first,
    /// then the rest, newest first.
    pub members: Vec<FoldMember>,
    pub open: bool,
}

impl SenderFold {
    /// Takes one conversation out (done or deleted here): whether it was there, and unread.
    pub fn take(&mut self, key: &Key) -> Option<bool> {
        let at = self.members.iter().position(|m| m.key == *key)?;
        let m = self.members.remove(at);
        self.recount();
        Some(m.unread)
    }
    /// Marks one read or unread: whether that changed anything.
    pub fn mark(&mut self, key: &Key, unread: bool) -> bool {
        let Some(m) = self.members.iter_mut().find(|m| m.key == *key && m.unread != unread) else { return false };
        m.unread = unread;
        self.recount();
        true
    }
    pub fn recount(&mut self) {
        self.count = Count { total: self.members.len(), unread: self.members.iter().filter(|m| m.unread).count() };
    }
    /// What "Mark all done" takes: all but those with something still to come.
    pub fn rest(&self) -> Vec<Key> {
        self.members.iter().filter(|m| m.ahead.is_none()).map(|m| m.key.clone()).collect()
    }
    /// The soonest thing still to come among them (they stand first, the soonest first).
    pub fn next_ahead(&self) -> Option<&Coming> {
        self.members.first()?.ahead.as_deref()
    }
    pub fn keys(&self) -> Vec<Key> {
        self.members.iter().map(|m| m.key.clone()).collect()
    }
}
