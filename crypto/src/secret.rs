//! 256-bit symmetric keys and authenticated encryption (XChaCha20-Poly1305).

use crate::{b64, pad, random_bytes, unb64_array, Error, Result};
use chacha20poly1305::{
    aead::{Aead, Payload},
    KeyInit, XChaCha20Poly1305, XNonce,
};
use hkdf::Hkdf;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use sha2::Sha256;
use std::fmt;
use zeroize::Zeroize;

pub const NONCE: usize = 24;
pub const TAG: usize = 16;

/// A 256-bit secret key. Wiped from memory when dropped; serialized as base64.
#[derive(Clone, PartialEq, Eq)]
pub struct SecretKey([u8; 32]);

impl SecretKey {
    pub fn generate() -> Self {
        SecretKey(random_bytes())
    }

    pub fn from_bytes(bytes: [u8; 32]) -> Self {
        SecretKey(bytes)
    }

    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    pub fn to_b64(&self) -> String {
        b64(&self.0)
    }

    pub fn from_b64(text: &str) -> Result<Self> {
        unb64_array(text).map(SecretKey)
    }

    /// An independent key for one use of this one (HKDF-SHA256, `label` as info).
    pub fn derive(&self, label: &str) -> SecretKey {
        let mut out = [0u8; 32];
        Hkdf::<Sha256>::new(None, &self.0)
            .expand(label.as_bytes(), &mut out)
            .expect("32 bytes is a valid HKDF length");
        SecretKey(out)
    }

    fn cipher(&self) -> XChaCha20Poly1305 {
        XChaCha20Poly1305::new(chacha20poly1305::Key::from_slice(&self.0))
    }

    /// Encrypts with a random nonce: `nonce (24) || ciphertext || tag (16)`. `aad` is
    /// authenticated but not stored: the same bytes must be given to [`SecretKey::open`].
    pub fn seal(&self, aad: &[u8], plaintext: &[u8]) -> Vec<u8> {
        let nonce: [u8; NONCE] = random_bytes();
        let mut out = nonce.to_vec();
        out.extend(self.seal_with_nonce(&nonce, aad, plaintext));
        out
    }

    /// Encrypts with a caller-chosen nonce (it must never repeat for this key). No nonce
    /// in the output.
    pub fn seal_with_nonce(&self, nonce: &[u8; NONCE], aad: &[u8], plaintext: &[u8]) -> Vec<u8> {
        self.cipher()
            .encrypt(XNonce::from_slice(nonce), Payload { msg: plaintext, aad })
            .expect("XChaCha20-Poly1305 encryption cannot fail on in-memory data")
    }

    pub fn open(&self, aad: &[u8], sealed: &[u8]) -> Result<Vec<u8>> {
        if sealed.len() < NONCE + TAG {
            return Err(Error::Decrypt);
        }
        let (nonce, body) = sealed.split_at(NONCE);
        self.open_with_nonce(nonce.try_into().unwrap(), aad, body)
    }

    pub fn open_with_nonce(&self, nonce: &[u8; NONCE], aad: &[u8], body: &[u8]) -> Result<Vec<u8>> {
        self.cipher()
            .decrypt(XNonce::from_slice(nonce), Payload { msg: body, aad })
            .map_err(|_| Error::Decrypt)
    }

    /// [`SecretKey::seal`] of a padded plaintext, bound to `label` (what the blob is for,
    /// so one kind of blob can never be passed off as another).
    pub fn seal_labeled(&self, label: &str, plaintext: &[u8]) -> Vec<u8> {
        self.seal(label.as_bytes(), &pad::pad(plaintext))
    }

    pub fn open_labeled(&self, label: &str, sealed: &[u8]) -> Result<Vec<u8>> {
        pad::unpad(&self.open(label.as_bytes(), sealed)?)
    }
}

impl Drop for SecretKey {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

impl fmt::Debug for SecretKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SecretKey(..)")
    }
}

impl Serialize for SecretKey {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_b64())
    }
}

impl<'de> Deserialize<'de> for SecretKey {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        SecretKey::from_b64(&text).map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seal_and_open() {
        let key = SecretKey::generate();
        let sealed = key.seal(b"ctx", b"bonjour");
        assert_eq!(key.open(b"ctx", &sealed).unwrap(), b"bonjour");
        // Wrong context, wrong key, tampering, truncation.
        assert_eq!(key.open(b"other", &sealed), Err(Error::Decrypt));
        assert_eq!(SecretKey::generate().open(b"ctx", &sealed), Err(Error::Decrypt));
        let mut bad = sealed.clone();
        *bad.last_mut().unwrap() ^= 1;
        assert_eq!(key.open(b"ctx", &bad), Err(Error::Decrypt));
        assert_eq!(key.open(b"ctx", &sealed[..20]), Err(Error::Decrypt));
        // Random nonces: the same plaintext never gives the same blob.
        assert_ne!(key.seal(b"ctx", b"bonjour"), sealed);
    }

    #[test]
    fn labeled_blobs_are_padded_and_bound() {
        let key = SecretKey::generate();
        let sealed = key.seal_labeled("note", b"hi");
        assert_eq!(sealed.len(), NONCE + pad::MIN_FRAME + TAG);
        assert_eq!(key.open_labeled("note", &sealed).unwrap(), b"hi");
        assert!(key.open_labeled("story", &sealed).is_err());
    }

    #[test]
    fn derive_is_stable_and_separated() {
        let key = SecretKey::generate();
        assert_eq!(key.derive("a"), key.derive("a"));
        assert_ne!(key.derive("a"), key.derive("b"));
        assert_ne!(&key.derive("a"), &key);
    }

    #[test]
    fn serde_as_base64() {
        let key = SecretKey::generate();
        let json = serde_json::to_string(&key).unwrap();
        assert_eq!(json, format!("\"{}\"", key.to_b64()));
        assert_eq!(serde_json::from_str::<SecretKey>(&json).unwrap(), key);
        assert_eq!(format!("{key:?}"), "SecretKey(..)");
    }
}
