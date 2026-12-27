//! Carrying a notification to an iPhone through Apple's push service (docs/phone-notifications.md).
//! What it says is sealed first; Apple's answer is turned into what to do next.

use std::time::Duration;

use serde::Serialize;

use super::seal::{PhoneKey, ROOM};

/// How long Apple keeps one for a phone that is off. The same for everything: a shorter time would
/// say that this one was a login code. The phone itself says nothing of a code that has run out.
const SHOWN_FOR: u64 = 24 * 3600;
const TAKEN_BACK_FOR: u64 = 3600;
/// Tags of handled conversations each push carries.
pub(super) const GONE: usize = 40;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Kind {
    #[default]
    Mail,
    Code,
    /// A sign-in link's mail. The link itself isn't sent.
    Link,
    Summary,
    Gone,
    /// The phone was signed out here: it takes this key's notifications off and asks for itself.
    SignedOut,
}

/// What one push says. Fields that don't apply are left out.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub(super) struct Say {
    pub(super) v: u8,
    pub(super) id: String,
    pub(super) kind: Kind,
    pub(super) sent: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) account: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) account_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) conversation: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) message: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) date: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) from: Option<String>,
    /// The domain a login code surely came from. A name is whatever its sender likes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) domain: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) subject: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) preview: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) ends: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) count: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) badge: Option<usize>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub(super) quiet: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(super) gone: Vec<String>,
}

/// One line of at most `most` characters: a sender chooses these words.
fn line(text: &str, most: usize) -> String {
    let words = text.split(|c: char| c.is_whitespace() || c.is_control()).filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ");
    if words.chars().count() <= most { words } else { words.chars().take(most.saturating_sub(1)).chain(['…']).collect() }
}

impl Say {
    /// As JSON that fits. The preview gives way first, then the subject, then the oldest tags.
    fn json(mut self) -> Option<Vec<u8>> {
        for (words, most) in [(&mut self.from, 80), (&mut self.subject, 200), (&mut self.preview, 300), (&mut self.account_name, 60)] {
            *words = words.take().map(|w| line(&w, most)).filter(|w| !w.is_empty());
        }
        self.gone.truncate(GONE);
        loop {
            let json = serde_json::to_vec(&self).ok()?;
            if json.len() <= ROOM {
                return Some(json);
            }
            let halve = |words: &mut Option<String>| {
                let n = words.as_ref().map_or(0, |w| w.chars().count());
                *words = words.take().filter(|_| n > 8).map(|w| line(&w, n / 2));
                n > 0
            };
            if !halve(&mut self.preview) && !halve(&mut self.subject) && self.gone.pop().is_none() {
                return None;
            }
        }
    }

    /// The push's body.
    pub(super) fn body(self, key: &PhoneKey) -> Option<Vec<u8>> {
        let aps = if matches!(self.kind, Kind::Gone | Kind::SignedOut) {
            serde_json::json!({ "content-available": 1 })
        } else {
            serde_json::json!({ "alert": { "title": "Aplos Mail", "body": "New mail" }, "sound": "default", "mutable-content": 1 })
        };
        let sealed = key.seal(&self.json()?)?;
        serde_json::to_vec(&serde_json::json!({ "aps": aps, "a": { "k": key.id(), "e": sealed } })).ok()
    }
}

/// How one push went.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Went {
    Sent,
    /// Not now, and how long Apple asked for, when it did.
    Later(Option<Duration>),
    /// Sent, but no answer came: it may have arrived.
    Unsure,
    /// The app is gone from the phone, or has another token by now.
    Gone,
    /// This token isn't one here: it may be the other of Apple's two services'.
    Elsewhere,
    /// The key isn't for this one of the two services: it may be for the other.
    OtherKey,
    Trouble(Trouble),
    /// The signature is too old: a new one is made for the next try.
    Expired,
    /// Apple will never take this one.
    Never,
}
/// What only the person can put right.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Trouble {
    /// The push key is refused.
    Key,
    /// The key doesn't belong to this app's name.
    App,
    /// Linked Macs have been out of touch for over a day; computed on GET /api/push, never stored.
    Apart,
}

pub(super) fn judge(status: u16, reason: &str, retry: Option<Duration>) -> Went {
    match (status, reason) {
        (200, _) => Went::Sent,
        (410, _) | (_, "Unregistered") => Went::Gone,
        (_, "BadDeviceToken") => Went::Elsewhere,
        (_, "ExpiredProviderToken") => Went::Expired,
        (_, "BadEnvironmentKeyInToken" | "BadEnvironmentKeyIdInToken") => Went::OtherKey,
        (_, "TooManyProviderTokenUpdates") => Went::Later(retry),
        (_, "DeviceTokenNotForTopic" | "TopicDisallowed" | "BadTopic" | "MissingTopic") => Went::Trouble(Trouble::App),
        (403, _) => Went::Trouble(Trouble::Key),
        (413, _) => Went::Never,
        _ => Went::Later(retry),
    }
}

/// Apple's service for apps from the App Store, or for ones put on by Xcode.
fn base(sandbox: bool) -> String {
    #[cfg(feature = "lab")]
    if let Some(port) = inbox_api::lab_var!("INBOX_TEST_APNS").ok().and_then(|p| p.parse::<u16>().ok()) {
        return format!("http://127.0.0.1:{port}/{}", if sandbox { "sandbox" } else { "live" });
    }
    format!("https://api.{}push.apple.com", if sandbox { "sandbox." } else { "" })
}

/// What a try at each of Apple's two services says together. Only a phone neither knows is gone: one
/// that a key can't reach waits for a better key.
pub(super) fn both(first: Went, second: Went) -> Went {
    match (first, second) {
        (Went::Elsewhere, Went::Elsewhere) => Went::Gone,
        (Went::OtherKey, Went::Elsewhere | Went::OtherKey | Went::Trouble(_)) | (Went::Elsewhere, Went::OtherKey | Went::Trouble(Trouble::Key)) => Went::Trouble(Trouble::Key),
        (_, second) => second,
    }
}

/// Whether a phone's own words may be put into an address and a header.
pub(super) fn sound(token: &str, topic: &str) -> bool {
    (64..=200).contains(&token.len()) && token.bytes().all(|b| b.is_ascii_hexdigit()) && (3..=155).contains(&topic.len()) && topic.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'))
}

pub(super) struct To<'a> {
    pub(super) token: &'a str,
    pub(super) topic: &'a str,
    pub(super) sandbox: bool,
    #[cfg(test)]
    pub(super) base: Option<&'a str>,
}

/// Sends one. `tag`: the notification it is or replaces; none for a silent push.
pub(super) async fn send(http: &reqwest::Client, authorization: &str, to: &To<'_>, tag: Option<&str>, body: Vec<u8>, now: u64) -> Went {
    let (kind, priority, keep) = if tag.is_some() { ("alert", "10", SHOWN_FOR) } else { ("background", "5", TAKEN_BACK_FOR) };
    let root = {
        #[cfg(test)]
        {
            to.base.map(|b| format!("{b}/{}", if to.sandbox { "sandbox" } else { "live" })).unwrap_or_else(|| base(to.sandbox))
        }
        #[cfg(not(test))]
        {
            base(to.sandbox)
        }
    };
    let mut request = http
        .post(format!("{root}/3/device/{}", to.token))
        .header("authorization", format!("bearer {authorization}"))
        .header("apns-topic", to.topic)
        .header("apns-push-type", kind)
        .header("apns-priority", priority)
        .header("apns-expiration", (now + keep).to_string());
    if let Some(tag) = tag {
        request = request.header("apns-collapse-id", tag);
    }
    match request.body(body).send().await {
        Ok(answer) => {
            #[derive(serde::Deserialize)]
            struct Why {
                #[serde(default)]
                reason: String,
            }
            let status = answer.status().as_u16();
            let retry = answer.headers().get("retry-after").and_then(|v| v.to_str().ok()?.trim().parse().ok()).map(Duration::from_secs);
            let reason = if status == 200 { String::new() } else { answer.bytes().await.ok().and_then(|b| serde_json::from_slice::<Why>(&b).ok()).map(|w| w.reason).unwrap_or_default() };
            judge(status, &reason, retry)
        }
        Err(e) if e.is_connect() || e.is_builder() => Went::Later(None),
        Err(_) => Went::Unsure,
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;

    fn key() -> PhoneKey {
        serde_json::from_str(r#""AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8""#).unwrap()
    }
    fn mail() -> Say {
        Say { v: 1, id: "p".into(), account: Some("acc-1".into()), conversation: Some("thr-1".into()), from: Some("Hannah Okafor".into()), subject: Some("Alder signage proof".into()), preview: Some("Before 5?".into()), ..Say::default() }
    }

    #[test]
    fn apple_sees_the_same_for_a_letter_a_code_and_a_summary() {
        let code = Say { kind: Kind::Code, code: Some("482913".into()), ends: Some(1), ..mail() };
        let bodies: Vec<serde_json::Value> = [mail(), code, Say { kind: Kind::Summary, count: Some(7), ..Say::default() }].into_iter().map(|s| serde_json::from_slice(&s.body(&key()).unwrap()).unwrap()).collect();
        for body in &bodies {
            assert_eq!(body["aps"], bodies[0]["aps"]);
            assert_eq!(body["a"]["e"].as_str().unwrap().len(), bodies[0]["a"]["e"].as_str().unwrap().len());
            let text = body.to_string();
            for word in ["Hannah", "Alder", "482913", "acc-1", "thr-1", "code", "summary"] {
                assert!(!text.contains(word), "{word}");
            }
            // Apple takes 4 KB at most.
            assert!(text.len() < 4000, "{}", text.len());
        }
    }

    #[test]
    fn whatever_a_sender_writes_it_fits_and_stays_one_line() {
        let loud = Say { from: Some("😀".repeat(5000)), subject: Some("\"\\\u{1}".repeat(5000)), preview: Some("ß\n".repeat(5000)), gone: vec!["x".repeat(22); 500], ..mail() };
        let json = loud.json().unwrap();
        assert!(json.len() <= ROOM);
        let said: serde_json::Value = serde_json::from_slice(&json).unwrap();
        assert!(!said["from"].as_str().unwrap().contains('\n') && said["conversation"] == "thr-1");
        assert_eq!(line("  Two\r\n words\t ", 20), "Two words");
        assert_eq!(line("abcdef", 4), "abc…");
    }

    #[test]
    fn what_apple_answers_is_understood() {
        let wait = Some(Duration::from_secs(9));
        for (status, reason, went) in [
            (200, "", Went::Sent),
            (410, "Unregistered", Went::Gone),
            (400, "BadDeviceToken", Went::Elsewhere),
            (403, "InvalidProviderToken", Went::Trouble(Trouble::Key)),
            (403, "ExpiredProviderToken", Went::Expired),
            (403, "BadEnvironmentKeyInToken", Went::OtherKey),
            (403, "BadEnvironmentKeyIdInToken", Went::OtherKey),
            (400, "DeviceTokenNotForTopic", Went::Trouble(Trouble::App)),
            (400, "TopicDisallowed", Went::Trouble(Trouble::App)),
            (413, "PayloadTooLarge", Went::Never),
            (429, "TooManyRequests", Went::Later(wait)),
            (503, "ServiceUnavailable", Went::Later(wait)),
            (500, "", Went::Later(wait)),
        ] {
            assert_eq!(judge(status, reason, wait), went, "{status} {reason}");
        }
    }

    #[test]
    fn a_key_for_one_service_alone_never_makes_a_phone_forgotten() {
        let key = Went::Trouble(Trouble::Key);
        for (first, second, together) in [(Went::Elsewhere, Went::Elsewhere, Went::Gone), (Went::OtherKey, Went::Elsewhere, key), (Went::Elsewhere, Went::OtherKey, key), (Went::Elsewhere, key, key), (Went::OtherKey, Went::Sent, Went::Sent), (Went::Elsewhere, Went::Later(None), Went::Later(None))] {
            assert_eq!(both(first, second), together, "{first:?} {second:?}");
        }
    }

    #[test]
    fn a_phone_cannot_put_anything_else_into_the_address() {
        let token = "0a".repeat(32);
        assert!(sound(&token, "me.kainoa.aplos.ios"));
        for (t, topic) in [("", "a.b.c"), ("../../x", "a.b.c"), (&*"zz".repeat(32), "a.b.c"), (&*token, ""), (&*token, "a b"), (&*token, "a\r\nx: y")] {
            assert!(!sound(t, topic), "{t} {topic}");
        }
    }
}
