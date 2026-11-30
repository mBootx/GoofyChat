//! Who is who: a user's master signing key, their signed devices, and safety codes.
//!
//! Each user has one Ed25519 **master key**, created on their first device and carried to
//! the others by device linking or the key backup. It signs every device of the user, so
//! the server cannot slip in a device of its own: apps only talk to devices signed by the
//! master key they pinned for that friend (trust on first use, checked in person with
//! [`safety_code`]).

use crate::{b64, sha256_hex, Error, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use vodozemac::{Curve25519PublicKey, Ed25519PublicKey, Ed25519SecretKey, Ed25519Signature};

/// A user's master signing key (secret: only on their devices and in their key backup).
pub struct UserIdentity {
    master: Ed25519SecretKey,
}

impl UserIdentity {
    pub fn generate() -> Self {
        UserIdentity { master: Ed25519SecretKey::new() }
    }

    /// The public master key, published on the server and pinned by friends.
    pub fn public_key(&self) -> String {
        self.master.public_key().to_base64()
    }

    /// Signs one of this user's devices.
    pub fn sign_device(&self, keys: &DeviceKeys) -> String {
        self.master.sign(&keys.canonical()).to_base64()
    }

    /// The secret, for the key backup and device linking only.
    pub fn export(&self) -> String {
        self.master.to_base64()
    }

    pub fn import(secret: &str) -> Result<Self> {
        let master = Ed25519SecretKey::from_base64(secret).map_err(|_| Error::Format("master key"))?;
        Ok(UserIdentity { master })
    }
}

/// The public keys of one device, as published on the server.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct DeviceKeys {
    pub user_id: i64,
    /// Random, chosen by the device.
    pub device_id: String,
    /// Olm identity key (base64).
    pub curve25519: String,
    /// Olm signing key (base64).
    pub ed25519: String,
}

impl DeviceKeys {
    /// The bytes both signatures cover.
    pub(crate) fn canonical(&self) -> Vec<u8> {
        format!(
            "goofychat-device-v1\n{}\n{}\n{}\n{}",
            self.user_id, self.device_id, self.curve25519, self.ed25519
        )
        .into_bytes()
    }
}

/// A device's keys with the device's own signature (proof it holds the Ed25519 key) and
/// the user's master signature.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct SignedDevice {
    #[serde(flatten)]
    pub keys: DeviceKeys,
    pub device_signature: String,
    pub master_signature: String,
}

impl SignedDevice {
    /// Checks the device belongs to `user_id` and is signed by their master key (the one
    /// the app pinned, not one the server just sent).
    pub fn verify(&self, user_id: i64, master_public: &str) -> Result<PeerDevice> {
        if self.keys.user_id != user_id {
            return Err(Error::Untrusted("device of another user"));
        }
        let master = public_key(master_public)?;
        let ed25519 = public_key(&self.keys.ed25519)?;
        let canonical = self.keys.canonical();
        check(&master, &canonical, &self.master_signature, "master signature")?;
        check(&ed25519, &canonical, &self.device_signature, "device signature")?;
        let curve25519 = Curve25519PublicKey::from_base64(&self.keys.curve25519)
            .map_err(|_| Error::Format("curve25519 key"))?;
        Ok(PeerDevice {
            user_id,
            device_id: self.keys.device_id.clone(),
            curve25519,
            ed25519,
        })
    }
}

/// A device whose keys were verified: the only thing Olm and Megolm code trusts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PeerDevice {
    pub user_id: i64,
    pub device_id: String,
    pub curve25519: Curve25519PublicKey,
    pub ed25519: Ed25519PublicKey,
}

impl PeerDevice {
    /// `"user:device"`, how key-sharing lists name a device.
    pub fn address(&self) -> String {
        address(self.user_id, &self.device_id)
    }
}

pub fn address(user_id: i64, device_id: &str) -> String {
    format!("{user_id}:{device_id}")
}

pub(crate) fn public_key(text: &str) -> Result<Ed25519PublicKey> {
    Ed25519PublicKey::from_base64(text).map_err(|_| Error::Format("ed25519 key"))
}

pub(crate) fn check(key: &Ed25519PublicKey, message: &[u8], signature: &str, what: &'static str) -> Result<()> {
    let signature = Ed25519Signature::from_base64(signature).map_err(|_| Error::Untrusted(what))?;
    key.verify(message, &signature).map_err(|_| Error::Untrusted(what))
}

/// The code two friends compare to be sure no one sits between them: 20 digits in groups
/// of five, the same on both sides (order of the arguments does not matter).
pub fn safety_code(user_a: i64, master_a: &str, user_b: i64, master_b: &str) -> Result<String> {
    let a = (user_a, public_key(master_a)?);
    let b = (user_b, public_key(master_b)?);
    let (first, second) = if a.0 <= b.0 { (a, b) } else { (b, a) };
    let mut hash = Sha256::new();
    hash.update(b"goofychat-safety-v1");
    for (id, key) in [first, second] {
        hash.update(id.to_be_bytes());
        hash.update(key.as_bytes());
    }
    let digest = hash.finalize();
    let mut wide = [0u8; 16];
    wide[7..].copy_from_slice(&digest[..9]);
    let digits = format!("{:020}", u128::from_be_bytes(wide) % 10u128.pow(20));
    Ok(digits
        .as_bytes()
        .chunks(5)
        .map(|c| std::str::from_utf8(c).unwrap())
        .collect::<Vec<_>>()
        .join(" "))
}

/// A short fingerprint of a master key, for logs and debugging screens.
pub fn fingerprint(master_public: &str) -> String {
    sha256_hex(master_public)[..12].to_string()
}

/// Base64 of an Ed25519 signature by a device or master key over `message`, checked with
/// the matching public key.
pub fn verify(public: &str, message: &[u8], signature: &str) -> Result<()> {
    check(&public_key(public)?, message, signature, "signature")
}

/// Random bytes as base64, the shape of tokens and secrets sent in JSON.
pub fn random_token() -> String {
    b64(&crate::random_bytes::<32>())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::olm::Device;

    #[test]
    fn signed_device_verifies() {
        let identity = UserIdentity::generate();
        let device = Device::new(7);
        let signed = device.signed(&identity);
        let peer = signed.verify(7, &identity.public_key()).unwrap();
        assert_eq!(peer.device_id, device.device_id());
        assert_eq!(peer.address(), format!("7:{}", device.device_id()));
    }

    #[test]
    fn forged_devices_are_refused() {
        let identity = UserIdentity::generate();
        let device = Device::new(7);
        let signed = device.signed(&identity);
        // Another master key (the server's own).
        let other = UserIdentity::generate();
        assert!(signed.verify(7, &other.public_key()).is_err());
        // Claimed for another user.
        assert!(signed.verify(8, &identity.public_key()).is_err());
        // The server swaps the identity key of a genuine device.
        let mut swapped = signed.clone();
        swapped.keys.curve25519 = Device::new(7).keys().curve25519;
        assert!(swapped.verify(7, &identity.public_key()).is_err());
        // Signed by the master key but the device does not hold its signing key.
        let impostor = Device::new(7);
        let mut stolen = signed.clone();
        stolen.keys.ed25519 = impostor.keys().ed25519;
        stolen.master_signature = identity.sign_device(&stolen.keys);
        assert!(stolen.verify(7, &identity.public_key()).is_err());
    }

    #[test]
    fn master_key_export() {
        let identity = UserIdentity::generate();
        let back = UserIdentity::import(&identity.export()).unwrap();
        assert_eq!(back.public_key(), identity.public_key());
        assert!(UserIdentity::import("nope").is_err());
    }

    #[test]
    fn safety_codes() {
        let (a, b, c) = (UserIdentity::generate(), UserIdentity::generate(), UserIdentity::generate());
        let ab = safety_code(1, &a.public_key(), 2, &b.public_key()).unwrap();
        assert_eq!(ab, safety_code(2, &b.public_key(), 1, &a.public_key()).unwrap());
        assert_ne!(ab, safety_code(1, &a.public_key(), 2, &c.public_key()).unwrap());
        assert_eq!(ab.len(), 23);
        assert!(ab.split(' ').all(|g| g.len() == 5 && g.bytes().all(|d| d.is_ascii_digit())));
        assert_eq!(fingerprint(&a.public_key()).len(), 12);
    }
}
