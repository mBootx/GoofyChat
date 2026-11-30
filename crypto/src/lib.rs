//! End-to-end encryption of Goofy Chat (see `docs/plan-e2ee.md`).
//!
//! Pure Rust, compiled into the app (wasm) and tested natively. The server never links
//! this crate: it only stores what comes out of it.
//!
//! - [`identity`]: a user's master signing key, signed device keys, safety codes.
//! - [`olm`]: a device and its Olm channels to other devices (to-device messages).
//! - [`group`]: conversation secrets (delivery token, event envelope) and Megolm sessions.
//! - [`audience`]: the per-user key shared with friends (profile, notes, stories).
//! - [`media`]: chunked file encryption with random access.
//! - [`backup`]: key backup wrapped by the recovery passphrase.
//! - [`keyring`]: one device's whole key state, the part the app drives (no I/O).
//! - [`secret`], [`pad`]: the symmetric primitives and length padding under all of it.

pub mod audience;
pub mod backup;
pub mod group;
pub mod identity;
pub mod keyring;
pub mod link;
pub mod media;
pub mod olm;
pub mod pad;
pub mod qr;
pub mod secret;

use base64::{engine::general_purpose::STANDARD_NO_PAD, Engine};
use sha2::{Digest, Sha256};
use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// Wrong key, or the data was tampered with or truncated.
    Decrypt,
    /// Malformed input: bad base64, JSON, length or version.
    Format(&'static str),
    /// A signature, identity or sender check failed.
    Untrusted(&'static str),
    /// An Olm session could not be created or used.
    Session(String),
    /// The key that opens this has not arrived (yet): retry after fetching to-device
    /// messages, else show the event as unreadable.
    MissingKey,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Decrypt => write!(f, "decryption failed"),
            Error::Format(what) => write!(f, "malformed data: {what}"),
            Error::Untrusted(what) => write!(f, "untrusted: {what}"),
            Error::Session(what) => write!(f, "olm session: {what}"),
            Error::MissingKey => write!(f, "key not received"),
        }
    }
}

impl std::error::Error for Error {}

pub type Result<T> = std::result::Result<T, Error>;

/// Unpadded standard base64, the encoding of every key and blob in JSON.
pub fn b64(bytes: &[u8]) -> String {
    STANDARD_NO_PAD.encode(bytes)
}

/// Decodes [`b64`] output; padded input is accepted too.
pub fn unb64(text: &str) -> Result<Vec<u8>> {
    STANDARD_NO_PAD
        .decode(text.trim_end_matches('='))
        .map_err(|_| Error::Format("base64"))
}

/// Decodes base64 that must hold exactly `N` bytes.
pub fn unb64_array<const N: usize>(text: &str) -> Result<[u8; N]> {
    unb64(text)?.try_into().map_err(|_| Error::Format("key length"))
}

/// Bytes from the system's secure random source (`crypto.getRandomValues` in the app).
pub fn random_bytes<const N: usize>() -> [u8; N] {
    let mut bytes = [0u8; N];
    getrandom::fill(&mut bytes).expect("no secure random source");
    bytes
}

/// A random id: 16 bytes as 32 lowercase hex characters.
pub fn random_id() -> String {
    hex(&random_bytes::<16>())
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// SHA-256 of a string as lowercase hex. The server stores this for delivery tokens and
/// delete secrets and computes it the same way (`sha2`, hex) to check them.
pub fn sha256_hex(text: &str) -> String {
    hex(&Sha256::digest(text.as_bytes()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_round_trip() {
        let bytes = random_bytes::<33>();
        assert_eq!(unb64(&b64(&bytes)).unwrap(), bytes);
        // Padded input from other encoders is accepted.
        assert_eq!(unb64("aGk=").unwrap(), b"hi");
        assert!(unb64("not base64!").is_err());
        assert!(unb64_array::<32>(&b64(&[1u8; 31])).is_err());
    }

    #[test]
    fn random_is_random() {
        assert_ne!(random_bytes::<32>(), random_bytes::<32>());
        assert_eq!(random_id().len(), 32);
    }

    #[test]
    fn sha256_matches_known_value() {
        assert_eq!(
            sha256_hex("abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }
}
