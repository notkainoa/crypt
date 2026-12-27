//! The push key of the person's Apple developer account, and the one place it is kept.
//!
//! `KeyPlace` is all the rest of the service knows of that place: today what this system keeps
//! passwords in (the keychain on a Mac), and a private file for a test profile. A server without one
//! gets another `KeyPlace`. The key is never logged, answered or written beside the phones.

use std::path::PathBuf;

use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use ring::rand::SystemRandom;
use ring::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

const SERVICE: &str = "me.kainoa.aplos.push";
const HANDLE: &str = "a10e0101-4a70-4c6f-9401-617070706e73";

/// Where the key lies.
pub(super) trait KeyPlace: Send + Sync {
    /// None: there is none, or it can't be read now.
    fn read(&self) -> Option<Zeroizing<String>>;
    fn write(&self, pem: &str) -> bool;
    fn remove(&self);
}

/// This system's own store of secrets.
pub(super) struct SystemPlace {
    pub(super) profile: PathBuf,
    pub(super) fixture: bool,
}
impl SystemPlace {
    fn open(&self) -> Option<Box<dyn inbox_engine::SecretStore>> {
        inbox_engine::open_secret(&self.profile, SERVICE, HANDLE, if self.fixture { "127.0.0.1" } else { "" }, self.fixture, false).ok()
    }
}
impl KeyPlace for SystemPlace {
    fn read(&self) -> Option<Zeroizing<String>> {
        self.open()?.get().ok()
    }
    fn write(&self, pem: &str) -> bool {
        self.open().is_some_and(|s| s.replace(pem).or_else(|_| s.put(pem)).is_ok())
    }
    fn remove(&self) {
        if let Some(s) = self.open() {
            let _gone = s.remove();
        }
    }
}

/// Which key it is: no secret, kept beside the phones.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Named {
    pub(super) key_id: String,
    pub(super) team_id: String,
}
impl Named {
    /// Ten capital letters and digits each, as Apple gives them out.
    pub(super) fn is_one(&self) -> bool {
        [&self.key_id, &self.team_id].iter().all(|s| s.len() == 10 && s.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit()))
    }
}

/// The signing key of a `.p8` file.
pub(super) fn signer(pem: &str) -> Option<EcdsaKeyPair> {
    let body = pem.trim().strip_prefix("-----BEGIN PRIVATE KEY-----")?.strip_suffix("-----END PRIVATE KEY-----")?;
    let bytes = Zeroizing::new(STANDARD.decode(body.split_whitespace().collect::<String>()).ok()?);
    EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &bytes, &SystemRandom::new()).ok()
}

/// The token Apple knows this sender by, from `now` (Unix seconds).
pub(super) fn token(signer: &EcdsaKeyPair, named: &Named, now: u64) -> Option<String> {
    let part = |v: serde_json::Value| serde_json::to_vec(&v).ok().map(|b| URL_SAFE_NO_PAD.encode(b));
    let signed = format!("{}.{}", part(serde_json::json!({ "alg": "ES256", "kid": named.key_id }))?, part(serde_json::json!({ "iss": named.team_id, "iat": now }))?);
    let signature = signer.sign(&SystemRandom::new(), signed.as_bytes()).ok()?;
    Some(format!("{signed}.{}", URL_SAFE_NO_PAD.encode(signature.as_ref())))
}

/// A key like Apple's, made up.
#[cfg(test)]
pub(super) fn made_up() -> String {
    let made = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &SystemRandom::new()).map(|k| STANDARD.encode(k.as_ref())).unwrap_or_default();
    let lines: Vec<&str> = made.as_bytes().chunks(64).filter_map(|c| std::str::from_utf8(c).ok()).collect();
    format!("-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n", lines.join("\n"))
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;
    use ring::signature::KeyPair as _;

    #[test]
    fn the_token_names_the_key_and_the_team_and_is_signed() {
        let named = Named { key_id: "ABC123DEFG".into(), team_id: "TEAM123456".into() };
        let signer = signer(&made_up()).unwrap();
        let token = token(&signer, &named, 1_798_140_000).unwrap();
        let (signed, signature) = token.rsplit_once('.').unwrap();
        ring::signature::UnparsedPublicKey::new(&ring::signature::ECDSA_P256_SHA256_FIXED, signer.public_key().as_ref()).verify(signed.as_bytes(), &URL_SAFE_NO_PAD.decode(signature).unwrap()).unwrap();
        let part = |n: usize| -> serde_json::Value { serde_json::from_slice(&URL_SAFE_NO_PAD.decode(signed.split('.').nth(n).unwrap()).unwrap()).unwrap() };
        assert_eq!(part(0), serde_json::json!({ "alg": "ES256", "kid": "ABC123DEFG" }));
        assert_eq!(part(1), serde_json::json!({ "iss": "TEAM123456", "iat": 1_798_140_000_u64 }));
    }

    #[test]
    fn what_is_no_key_is_refused() {
        for bad in ["", "-----BEGIN PRIVATE KEY-----\n-----END PRIVATE KEY-----", "-----BEGIN PRIVATE KEY-----\nbm90IGEga2V5\n-----END PRIVATE KEY-----", "-----BEGIN EC PRIVATE KEY-----\nbm90\n-----END EC PRIVATE KEY-----"] {
            assert!(signer(bad).is_none(), "{bad}");
        }
        // As a file from Windows, or pasted with room around it.
        assert!(signer(&format!("\r\n{}\r\n", made_up().replace('\n', "\r\n"))).is_some());
        let named = |key: &str, team: &str| Named { key_id: key.into(), team_id: team.into() };
        assert!(named("ABC123DEFG", "TEAM123456").is_one());
        assert!(!named("abc123defg", "TEAM123456").is_one() && !named("ABC123DEFG", "").is_one());
    }
}
