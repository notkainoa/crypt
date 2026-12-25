//! Newsletter reading stats and honest keep / mute / unsubscribe advice.
//! Pure data types shared between the store, engine, and clients.
use crate::mail::Unsubscribe;
use serde::{Deserialize, Serialize};

/// One honest suggestion for a newsletter sender based on actual opens.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Advice {
    Keep,
    Mute,
    Unsubscribe,
    TooSoon,
}

/// Reading stats and advice for one newsletter sender in one account.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NewsletterReading {
    pub account: String,
    /// The sender's address, lowercased.
    pub sender: String,
    /// Clean display name from their newest issue; falls back to `sender`.
    pub name: String,
    /// Issues counted since `since_ms` (within the 90-day lookback window).
    pub issues: u32,
    /// How many of those issues were truly opened (`conversation_viewed.opened_ms`).
    pub opened: u32,
    /// Timestamp (UTC ms) of the newest issue in the 90-day window.
    pub last_issue_ms: i64,
    /// Most recent time (UTC ms) an issue from this sender was opened, if ever in the window.
    pub last_opened_ms: Option<i64>,
    /// Consecutive most-recent tracked issues that were never opened.
    pub unopened_in_a_row: u32,
    /// Average issues per 30-day month across the 90-day window.
    pub per_month: f32,
    /// How far back open counts are tracked (UTC ms).
    pub since_ms: i64,
    /// Newest message with a `List-Unsubscribe` header: `(message, conversation, Unsubscribe)`.
    pub unsubscribe: Option<(String, String, Unsubscribe)>,
    /// True when mail kept arriving past the post-unsubscribe grace period.
    pub still_sending: bool,
    /// The person starred or answered its mail, or chose to keep it: never advised away, however
    /// little of it they open.
    #[serde(default)]
    pub prized: bool,
    pub advice: Advice,
    /// One plain sentence explaining `advice`, with numbers.
    pub because: String,
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::mail::UnsubscribeMail;

    #[test]
    fn reading_serde_round_trip() {
        let item = NewsletterReading {
            account: "acct1".into(),
            sender: "digest@example.test".into(),
            name: "Example Digest".into(),
            issues: 10,
            opened: 9,
            last_issue_ms: 1_780_000_000_000,
            last_opened_ms: Some(1_780_000_060_000),
            unopened_in_a_row: 0,
            per_month: 3.33,
            since_ms: 1_772_224_000_000,
            unsubscribe: Some((
                "e10".into(),
                "c10".into(),
                Unsubscribe {
                    https: vec!["https://example.test/unsub".into()],
                    mailto: vec![UnsubscribeMail {
                        to: "unsub@example.test".into(),
                        subject: "Unsubscribe".into(),
                        body: String::new(),
                    }],
                    one_click: true,
                    done_ms: None,
                    done_how: None,
                },
            )),
            still_sending: false,
            prized: false,
            advice: Advice::Keep,
            because: "You opened 9 of the last 10.".into(),
        };
        let json = serde_json::to_string(&item).expect("serialize");
        assert!(json.contains("\"advice\":\"keep\""));
        let back: NewsletterReading = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(back, item);

        for (variant, expected) in [
            (Advice::Keep, "\"keep\""),
            (Advice::Mute, "\"mute\""),
            (Advice::Unsubscribe, "\"unsubscribe\""),
            (Advice::TooSoon, "\"too_soon\""),
        ] {
            let s = serde_json::to_string(&variant).expect("serialize advice");
            assert_eq!(s, expected);
            let parsed: Advice = serde_json::from_str(&s).expect("deserialize advice");
            assert_eq!(parsed, variant);
        }
    }
}
