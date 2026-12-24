//! Why a command could not be done.
use crate::TroubleKind;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error, Serialize, Deserialize)]
pub enum Fault {
    #[error("{0}")]
    Provider(inbox_source::ProviderFailure),
    #[error("This profile is open in another writer.")]
    Busy,
    #[error("The mail server cannot be reached.")]
    Offline,
    #[error("Sign-in is required; check your credentials or authorise the account again.")]
    AuthRequired,
    #[error("A verified TLS connection could not be established.")]
    Certificate,
    #[error("The mail server refused the request.")]
    ServerRefused,
    #[error("The credential store is unavailable.")]
    Credentials,
    #[error("The provider asked Aplos Mail to retry after {0} seconds.")]
    RateLimited(u64),
    #[error("This action is unavailable for a read-only account.")]
    ReadOnly,
    #[error("The mailbox changed. Refresh and try again.")]
    Stale,
    #[error("The command or target is invalid.")]
    Invalid,
    #[error("{}", crate::state::storage_words())]
    Storage,
    #[error("The engine is at capacity. Retry on a later frame.")]
    Full,
    #[error("The engine stopped.")]
    Closed,
}
impl From<inbox_source::SourceError> for Fault {
    fn from(e: inbox_source::SourceError) -> Self {
        use inbox_source::SourceError as S;
        match e {
            S::Provider(p) => Self::Provider(p),
            S::Protocol => Self::Provider(inbox_source::ProviderFailure::local(
                inbox_source::FailureKind::InvalidResponse,
                "invalidResponse",
            )),
            S::Limit => Self::Provider(inbox_source::ProviderFailure::local(
                inbox_source::FailureKind::Limit,
                "responseLimit",
            )),
            S::Offline | S::NotSent => Self::Offline,
            S::Credentials => Self::Credentials,
            S::Authorization => Self::AuthRequired,
            S::Tls => Self::Certificate,
            S::InvalidCheckpoint | S::Gone => Self::Stale,
            S::RetryAfter(delay) => Self::RateLimited(delay),
            S::Throttled => Self::RateLimited(1),
            S::Unsupported => Self::Invalid,
            _ => Self::ServerRefused,
        }
    }
}
impl Fault {
    pub fn unavailable(&self) -> bool {
        matches!(
            self,
            Self::Offline
                | Self::Provider(inbox_source::ProviderFailure {
                    kind: inbox_source::FailureKind::Unavailable,
                    ..
                })
        )
    }
    pub fn retry_after(&self) -> Option<u64> {
        match self {
            Self::RateLimited(s) => Some(*s),
            Self::Provider(p) if p.kind == inbox_source::FailureKind::RateLimited => p.retry_after,
            _ => None,
        }
    }
}
impl Fault {
    pub fn trouble_kind(&self) -> TroubleKind {
        use inbox_source::FailureKind as K;
        match self {
            Self::Offline => TroubleKind::Offline,
            Self::AuthRequired | Self::Credentials => TroubleKind::SignIn,
            Self::Certificate => TroubleKind::Certificate,
            Self::ServerRefused | Self::ReadOnly => TroubleKind::ServerRefusing,
            Self::RateLimited(_) => TroubleKind::RateLimited,
            Self::Storage => TroubleKind::Storage,
            Self::Provider(p) => match p.kind {
                K::RateLimited => TroubleKind::RateLimited,
                K::Unavailable => TroubleKind::Unavailable,
                K::Permission | K::Refused | K::InvalidRequest | K::NotFound => TroubleKind::ServerRefusing,
                K::InvalidResponse | K::Limit => TroubleKind::Other,
            },
            _ => TroubleKind::Other,
        }
    }
}
impl Fault {
    /// A stable code for the fault: the provider's reason, else the kind's name.
    pub fn code(&self) -> String {
        match self {
            Fault::Provider(p) => p.reason.to_string(),
            Fault::RateLimited(_) => "rateLimited".into(),
            other => {
                let d = format!("{other:?}");
                let name = d.split(['(', ' ', '{']).next().unwrap_or_default();
                let mut c = name.chars();
                c.next().map(|f| f.to_ascii_lowercase().to_string() + c.as_str()).unwrap_or_default()
            }
        }
    }
}
