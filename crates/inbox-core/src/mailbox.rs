//! Lookups over accounts and mailboxes, and what filing a conversation means per account.

use std::collections::HashMap;

use crate::model::{Account, AccountId, Filing, MailData, Mailbox, MailboxId, MailboxRole, Thread};

/// Which mail a navigator-scoped list shows.
#[derive(Clone, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum MailScope {
    /// Every account's inbox.
    Inboxes,
    Starred,
    Mailbox(MailboxId),
}

impl MailScope {
    pub fn mailbox_id(&self) -> &str {
        match self {
            Self::Inboxes => "@inboxes",
            Self::Starred => "@starred",
            Self::Mailbox(id) => id.as_str(),
        }
    }
}

/// Accounts and mailboxes by id, built once from the data.
#[derive(Clone, Debug)]
pub struct Directory {
    accounts: Vec<Account>,
    mailboxes: Vec<Mailbox>,
    mailbox_index: HashMap<MailboxId, usize>,
    owner_emails: Vec<String>,
}

impl Directory {
    pub fn new(data: &MailData) -> Self {
        Directory {
            accounts: data.accounts.clone(),
            mailboxes: data.mailboxes.clone(),
            mailbox_index: data.mailboxes.iter().enumerate().map(|(i, m)| (m.id.clone(), i)).collect(),
            owner_emails: data.accounts.iter().map(|a| a.address.clone()).collect(),
        }
    }

    pub fn accounts(&self) -> &[Account] {
        &self.accounts
    }

    pub fn account(&self, id: &AccountId) -> Option<&Account> {
        self.accounts.iter().find(|a| &a.id == id)
    }

    pub fn mailbox(&self, id: &MailboxId) -> Option<&Mailbox> {
        self.mailbox_index.get(id).map(|&i| &self.mailboxes[i])
    }

    /// An account's mailboxes in the order its provider lists them.
    pub fn mailboxes_of<'a>(&'a self, account: &'a AccountId) -> impl Iterator<Item = &'a Mailbox> + 'a {
        self.mailboxes.iter().filter(move |m| &m.account == account)
    }

    /// One of the person's own addresses.
    pub fn is_mine(&self, email: &str) -> bool {
        self.owner_emails.iter().any(|e| e == email)
    }

    fn role(&self, id: &MailboxId) -> Option<MailboxRole> {
        self.mailbox(id).map(|m| m.role)
    }

    pub fn in_inbox(&self, t: &Thread) -> bool {
        t.mailboxes.iter().any(|id| self.role(id) == Some(MailboxRole::Inbox))
    }

    pub fn in_trash(&self, t: &Thread) -> bool {
        t.mailboxes.iter().any(|id| self.role(id) == Some(MailboxRole::Trash))
    }

    pub fn in_scope(&self, t: &Thread, scope: &MailScope) -> bool {
        match scope {
            MailScope::Inboxes => self.in_inbox(t),
            MailScope::Starred => t.starred && !self.in_trash(t),
            MailScope::Mailbox(id) => {
                let Some(mailbox) = self.mailbox(id) else { return false };
                if mailbox.account != t.account {
                    return false;
                }
                let labels = self.account(&t.account).is_some_and(|a| a.filing == Filing::Labels);
                // A label account's archive is "All mail": everything not in the trash.
                if mailbox.role == MailboxRole::Archive && labels {
                    return !self.in_trash(t);
                }
                t.mailboxes.contains(id)
            }
        }
    }

    /// Where a conversation goes when archived: the archive folder, or its labels without the inbox.
    pub fn archived(&self, t: &Thread) -> Vec<MailboxId> {
        match self.account(&t.account).map(|a| a.filing) {
            Some(Filing::Labels) => t.mailboxes.iter().filter(|id| self.role(id) == Some(MailboxRole::Custom)).cloned().collect(),
            _ => vec![MailboxId::new(format!("{}:archive", t.account))],
        }
    }

    pub fn trashed(&self, t: &Thread) -> Vec<MailboxId> {
        vec![MailboxId::new(format!("{}:trash", t.account))]
    }

    /// The labels and folders a row shows: custom ones, never the one being viewed.
    pub fn chips<'a>(&'a self, t: &'a Thread, scope: &'a MailScope) -> impl Iterator<Item = &'a Mailbox> + 'a {
        t.mailboxes.iter().filter_map(move |id| {
            let m = self.mailbox(id)?;
            let viewing = matches!(scope, MailScope::Mailbox(s) if s == id);
            (m.role == MailboxRole::Custom && !viewing).then_some(m)
        })
    }

    /// The list's title for a navigator scope.
    pub fn scope_title(&self, scope: &MailScope) -> String {
        match scope {
            MailScope::Inboxes => "Inbox".into(),
            MailScope::Starred => "Starred".into(),
            MailScope::Mailbox(id) => match self.mailbox(id) {
                Some(m) if m.role == MailboxRole::Inbox => {
                    format!("{} inbox", self.account(&m.account).map_or("", |a| a.name.as_str()))
                }
                Some(m) => m.name.clone(),
                None => "Inbox".into(),
            },
        }
    }
}
