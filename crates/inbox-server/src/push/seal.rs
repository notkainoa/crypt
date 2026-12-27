//! What a notification says, sealed for one phone (docs/phone-notifications.md). Apple carries it
//! and can't read it; every one has the same size.

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use ring::rand::{SecureRandom as _, SystemRandom};
use ring::{aead, digest, hmac};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// The plaintext's size, whatever it says: two bytes of length, the JSON, zeros.
const SIZE: usize = 2400;
/// The most a push may say, in bytes of JSON.
pub(super) const ROOM: usize = SIZE - 2;
const VERSION: u8 = 1;
const STOP: &[u8] = b"aplos push stop 1\n";

/// The key a phone made and sent over its own signed-in connection. Never shown, not even by `{:?}`.
#[derive(Clone, PartialEq, Eq)]
pub(super) struct PhoneKey([u8; 32]);

impl std::fmt::Debug for PhoneKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PhoneKey(..)")
    }
}
impl Serialize for PhoneKey {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&URL_SAFE_NO_PAD.encode(self.0))
    }
}
impl<'de> Deserialize<'de> for PhoneKey {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let text = String::deserialize(d)?;
        URL_SAFE_NO_PAD.decode(text).ok().and_then(|b| <[u8; 32]>::try_from(b).ok()).map(PhoneKey).ok_or_else(|| serde::de::Error::custom("not a key"))
    }
}

impl PhoneKey {
    /// What the phone finds this key by.
    pub(super) fn id(&self) -> String {
        let mut sum = digest::Context::new(&digest::SHA256);
        sum.update(b"aplos push key 1\n");
        sum.update(&self.0);
        sum.finish().as_ref().iter().take(8).map(|b| format!("{b:02x}")).collect()
    }

    /// The name a conversation has towards Apple: the same each time, and nothing to anybody else.
    pub(super) fn tag(&self, account: &str, conversation: &str) -> String {
        let key = hmac::Key::new(hmac::HMAC_SHA256, &self.0);
        let mut text = URL_SAFE_NO_PAD.encode(hmac::sign(&key, format!("aplos push tag 1\n{account}\n{conversation}").as_bytes()));
        text.truncate(22);
        text
    }

    /// The word with which a phone that has left ends its notifications here, and can do nothing else.
    #[cfg(test)]
    pub(super) fn stop(&self) -> String {
        URL_SAFE_NO_PAD.encode(hmac::sign(&hmac::Key::new(hmac::HMAC_SHA256, &self.0), STOP))
    }
    /// Whether this is that word, in the same time whatever it is.
    pub(super) fn stops(&self, word: &str) -> bool {
        URL_SAFE_NO_PAD.decode(word).is_ok_and(|tag| hmac::verify(&hmac::Key::new(hmac::HMAC_SHA256, &self.0), STOP, &tag).is_ok())
    }

    /// `json` sealed under a fresh nonce. None when it is too long, or this system has no randomness.
    pub(super) fn seal(&self, json: &[u8]) -> Option<String> {
        let mut nonce = [0; 12];
        SystemRandom::new().fill(&mut nonce).ok()?;
        self.seal_with(json, nonce)
    }

    fn seal_with(&self, json: &[u8], nonce: [u8; 12]) -> Option<String> {
        if json.len() > ROOM {
            return None;
        }
        let mut text = Vec::with_capacity(SIZE + 16);
        text.extend_from_slice(&u16::try_from(json.len()).ok()?.to_be_bytes());
        text.extend_from_slice(json);
        text.resize(SIZE, 0);
        let key = aead::LessSafeKey::new(aead::UnboundKey::new(&aead::AES_256_GCM, &self.0).ok()?);
        let beside = format!("aplos push 1\n{}", self.id());
        key.seal_in_place_append_tag(aead::Nonce::assume_unique_for_key(nonce), aead::Aad::from(beside.as_bytes()), &mut text).ok()?;
        let mut out = Vec::with_capacity(1 + nonce.len() + text.len());
        out.push(VERSION);
        out.extend_from_slice(&nonce);
        out.extend_from_slice(&text);
        Some(URL_SAFE_NO_PAD.encode(out))
    }

    /// The other side's half, for the tests.
    #[cfg(test)]
    pub(super) fn open(&self, sealed: &str) -> Option<Vec<u8>> {
        let bytes = URL_SAFE_NO_PAD.decode(sealed).ok()?;
        let (head, rest) = bytes.split_at_checked(13)?;
        let nonce = aead::Nonce::try_assume_unique_for_key(&head[1..]).ok()?;
        let key = aead::LessSafeKey::new(aead::UnboundKey::new(&aead::AES_256_GCM, &self.0).ok()?);
        let mut text = rest.to_vec();
        let plain = key.open_in_place(nonce, aead::Aad::from(format!("aplos push 1\n{}", self.id()).as_bytes()), &mut text).ok()?;
        let n = usize::from(u16::from_be_bytes([plain[0], plain[1]]));
        plain.get(2..2 + n).map(<[u8]>::to_vec)
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;

    #[derive(Deserialize)]
    struct Vector {
        key: PhoneKey,
        nonce: String,
        k: String,
        account: String,
        conversation: String,
        tag: String,
        stop: String,
        json: String,
        e: String,
    }

    /// Made by a third program, so that neither side only agrees with itself.
    #[test]
    fn it_seals_as_the_phone_expects() {
        let v: Vector = serde_json::from_str(include_str!("../../../../docs/phone-notifications.vector.json")).unwrap();
        assert_eq!(v.key.id(), v.k);
        assert_eq!(v.key.tag(&v.account, &v.conversation), v.tag);
        assert_eq!(v.key.stop(), v.stop);
        assert!(v.key.stops(&v.stop) && !PhoneKey([8; 32]).stops(&v.stop) && !v.key.stops("") && !v.key.stops(&v.stop[..42]));
        let nonce = URL_SAFE_NO_PAD.decode(&v.nonce).unwrap().try_into().unwrap();
        assert_eq!(v.key.seal_with(v.json.as_bytes(), nonce).unwrap(), v.e);
        assert_eq!(v.key.open(&v.e).unwrap(), v.json.as_bytes());
    }

    #[test]
    fn long_or_short_it_looks_the_same_and_never_twice_alike() {
        let key = PhoneKey([7; 32]);
        let (a, b, long) = (key.seal(b"{}").unwrap(), key.seal(b"{}").unwrap(), key.seal(&[b'x'; ROOM]).unwrap());
        assert_ne!(a, b);
        assert_eq!(a.len(), long.len());
        assert!(key.seal(&[b'x'; ROOM + 1]).is_none());
        assert!(PhoneKey([8; 32]).open(&a).is_none());
        assert_eq!(format!("{key:?}"), "PhoneKey(..)");
    }
}
