//! Who the servers and devices are: their keys (P-256), the signed list of them, invitations, and
//! what a device signs. Pure: no network, no files, no store, so what reads a stranger's bytes is in
//! one place.
mod identity;
mod invite;
mod list;
pub use identity::{
    Identity, PublicKey, ServerId, certificate_key, commitment, confirm_code, device_proof,
    key_claim_proof, open_key, pairing_proof, seal_key, verify,
};
pub use invite::Invite;
pub use list::{Device, DeviceId, Facts, Kind, List, Merged, Server, device_id};

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    #[error("not in this build")]
    Unsupported,
    /// Too long, malformed, or a signature that doesn't hold.
    #[error("not valid")]
    Invalid,
    /// The key file was made on another computer: never used (the profile was copied).
    #[error("made on another computer")]
    OtherComputer,
    /// A removed id or key: it never comes back.
    #[error("removed")]
    Removed,
    /// Another list's.
    #[error("another mesh")]
    OtherMesh,
    /// As many devices of this member's adding are there as may be: one has to go first.
    #[error("too many devices")]
    Full,
    /// As many of this member's adding were removed as may be kept in mind. No old one is dropped for a new
    /// one: its key would let it in again.
    #[error("too many removed devices")]
    Marks,
    /// The list itself has no room for another, whoever filled it.
    #[error("no room in the list")]
    NoRoom,
}

/// Base64url without padding, as every key, nonce and signature is written.
pub(crate) fn b64(bytes: &[u8]) -> String {
    use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
    URL_SAFE_NO_PAD.encode(bytes)
}

/// The bytes of base64url text; None for anything else.
pub(crate) fn unb64(text: &str) -> Option<Vec<u8>> {
    use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
    URL_SAFE_NO_PAD.decode(text).ok()
}

/// The first 16 hex characters of a SHA-256: a server's, a device's or a mesh's name.
pub(crate) fn hex16(digest: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(16);
    for byte in digest.iter().take(8) {
        // Writing to a String cannot fail.
        let _ignored = write!(out, "{byte:02x}");
    }
    out
}

/// 16 lowercase hex characters.
pub(crate) fn is_hex16(text: &str) -> bool {
    text.len() == 16 && text.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// SHA-256 of these parts, one after another.
pub(crate) fn sha256(parts: &[&[u8]]) -> [u8; 32] {
    let mut context = ring::digest::Context::new(&ring::digest::SHA256);
    for part in parts {
        context.update(part);
    }
    context.finish().as_ref().try_into().unwrap_or_default()
}
