//! The key backup stored on the server, and the recovery passphrase that unlocks it.
//!
//! A random **backup key** seals the backup ([`seal_backup`]). The backup key itself is
//! stored twice: wrapped by the recovery passphrase (Argon2id, [`wrap`]) on the server, and
//! sent to the user's own devices over Olm when they are linked. The server never sees the
//! passphrase or the backup key.
//!
//! The passphrase is trimmed; nothing else is normalised, so the app should keep it to
//! what the user typed (no autocorrect on the field).

use crate::{
    audience::AudienceKey,
    b64,
    group::{BackedUpRoomKey, ConversationSecret},
    random_bytes,
    secret::SecretKey,
    unb64, Error, Result,
};
use argon2::{Algorithm, Argon2, Params, Version};
use serde::{Deserialize, Serialize};

/// Shortest accepted recovery passphrase, in characters.
pub const MIN_PASSPHRASE_CHARS: usize = 12;
const BACKUP_LABEL: &str = "goofychat/backup/v1";

/// Argon2id cost. Wrapped keys keep the cost they were made with.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub struct KdfParams {
    /// Memory in KiB.
    pub m_kib: u32,
    /// Passes.
    pub t: u32,
    /// Lanes.
    pub p: u32,
}

impl KdfParams {
    /// 64 MiB, 3 passes: about a second in the app on a phone.
    pub const RECOMMENDED: KdfParams = KdfParams { m_kib: 64 * 1024, t: 3, p: 1 };
    /// Below this the wrapped key is refused: a server could otherwise hand out a cheap
    /// one to brute-force the passphrase it would get back.
    pub const MINIMUM: KdfParams = KdfParams { m_kib: 19 * 1024, t: 2, p: 1 };

    fn strong_enough(&self) -> bool {
        self.m_kib >= Self::MINIMUM.m_kib && self.t >= Self::MINIMUM.t && self.p >= 1 && self.p <= 16
    }
}

/// The backup key wrapped by the passphrase, as stored on the server.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct WrappedKey {
    pub version: u8,
    pub salt: String,
    pub kdf: KdfParams,
    pub sealed: String,
}

pub fn passphrase_ok(passphrase: &str) -> bool {
    passphrase.trim().chars().count() >= MIN_PASSPHRASE_CHARS
}

fn stretch(passphrase: &str, salt: &[u8], kdf: KdfParams) -> Result<SecretKey> {
    if !kdf.strong_enough() {
        return Err(Error::Untrusted("weak key derivation settings"));
    }
    let params = Params::new(kdf.m_kib, kdf.t, kdf.p, Some(32)).map_err(|_| Error::Format("kdf settings"))?;
    let mut out = [0u8; 32];
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password_into(passphrase.trim().as_bytes(), salt, &mut out)
        .map_err(|_| Error::Format("kdf input"))?;
    Ok(SecretKey::from_bytes(out))
}

fn wrap_label(kdf: KdfParams) -> String {
    format!("goofychat/backup-key/v1/{}/{}/{}", kdf.m_kib, kdf.t, kdf.p)
}

/// Wraps the backup key with the passphrase (slow on purpose: run it off the UI's hot
/// path and show a spinner).
pub fn wrap(passphrase: &str, backup_key: &SecretKey, kdf: KdfParams) -> Result<WrappedKey> {
    if !passphrase_ok(passphrase) {
        return Err(Error::Format("passphrase too short"));
    }
    let salt: [u8; 16] = random_bytes();
    let stretched = stretch(passphrase, &salt, kdf)?;
    let sealed = stretched.seal(wrap_label(kdf).as_bytes(), backup_key.as_bytes());
    Ok(WrappedKey { version: 1, salt: b64(&salt), kdf, sealed: b64(&sealed) })
}

/// Unwraps the backup key. A wrong passphrase gives [`Error::Decrypt`].
pub fn unwrap(passphrase: &str, wrapped: &WrappedKey) -> Result<SecretKey> {
    if wrapped.version != 1 {
        return Err(Error::Format("wrapped key version"));
    }
    let stretched = stretch(passphrase, &unb64(&wrapped.salt)?, wrapped.kdf)?;
    let bytes = stretched.open(wrap_label(wrapped.kdf).as_bytes(), &unb64(&wrapped.sealed)?)?;
    Ok(SecretKey::from_bytes(bytes.try_into().map_err(|_| Error::Format("backup key"))?))
}

/// Everything a new device needs to read the user's past and act as them.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default)]
#[serde(default)]
pub struct BackupContents {
    /// The master signing key ([`crate::identity::UserIdentity::export`]).
    pub master: String,
    /// The user's own audience keys, every epoch.
    pub audience: Vec<AudienceKey>,
    /// Friends' audience keys (to read their old stories and notes).
    pub friends_audience: Vec<AudienceKey>,
    pub conversations: Vec<ConversationSecret>,
    pub room_keys: Vec<BackedUpRoomKey>,
    /// Key of the account data blob (sticker library, synced settings).
    pub account_data_key: Option<crate::secret::SecretKey>,
    /// Master keys pinned for other users (trust on first use), so a new device does not
    /// trust whatever the server shows it.
    pub masters: std::collections::BTreeMap<i64, String>,
}

/// Seals the backup contents with the backup key (base64, what the server stores).
pub fn seal_backup(backup_key: &SecretKey, contents: &BackupContents) -> String {
    let json = serde_json::to_vec(contents).expect("backup serializes");
    b64(&backup_key.seal_labeled(BACKUP_LABEL, &json))
}

pub fn open_backup(backup_key: &SecretKey, sealed: &str) -> Result<BackupContents> {
    let json = backup_key.open_labeled(BACKUP_LABEL, &unb64(sealed)?)?;
    serde_json::from_slice(&json).map_err(|_| Error::Format("backup contents"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::identity::UserIdentity;

    #[test]
    fn passphrase_wraps_the_backup_key() {
        let key = SecretKey::generate();
        let phrase = "  cheval batterie agrafe correcte  ";
        let wrapped = wrap(phrase, &key, KdfParams::RECOMMENDED).unwrap();
        // Stored as JSON on the server.
        let wrapped: WrappedKey = serde_json::from_str(&serde_json::to_string(&wrapped).unwrap()).unwrap();
        assert_eq!(unwrap("cheval batterie agrafe correcte", &wrapped).unwrap(), key);
        assert_eq!(unwrap("cheval batterie agrafe correctE", &wrapped), Err(Error::Decrypt));
    }

    #[test]
    fn refuses_weak_settings_and_short_phrases() {
        let key = SecretKey::generate();
        assert!(wrap("court", &key, KdfParams::RECOMMENDED).is_err());
        assert!(!passphrase_ok("   onze car   "));
        assert!(passphrase_ok("douze carac."));
        let cheap = KdfParams { m_kib: 1024, t: 1, p: 1 };
        assert_eq!(wrap("assez long pour passer", &key, cheap), Err(Error::Untrusted("weak key derivation settings")));
        // A server lowering the cost of a stored key: refused before any work.
        let mut wrapped = wrap("assez long pour passer", &key, KdfParams::MINIMUM).unwrap();
        wrapped.kdf = cheap;
        assert!(unwrap("assez long pour passer", &wrapped).is_err());
        // Raising it does not help either: the settings are bound to the sealed key.
        let mut wrapped = wrap("assez long pour passer", &key, KdfParams::MINIMUM).unwrap();
        wrapped.kdf.t += 1;
        assert!(unwrap("assez long pour passer", &wrapped).is_err());
    }

    #[test]
    fn backup_round_trip() {
        let key = SecretKey::generate();
        let identity = UserIdentity::generate();
        let contents = BackupContents {
            master: identity.export(),
            audience: vec![AudienceKey::generate(1)],
            conversations: vec![ConversationSecret::generate(3, 1)],
            account_data_key: Some(SecretKey::generate()),
            ..Default::default()
        };
        let sealed = seal_backup(&key, &contents);
        assert_eq!(open_backup(&key, &sealed).unwrap(), contents);
        assert!(open_backup(&SecretKey::generate(), &sealed).is_err());
        let restored = UserIdentity::import(&open_backup(&key, &sealed).unwrap().master).unwrap();
        assert_eq!(restored.public_key(), identity.public_key());
        // Older backups without newer fields still load.
        let partial = b64(&key.seal_labeled(BACKUP_LABEL, br#"{"master":"x"}"#));
        assert_eq!(open_backup(&key, &partial).unwrap().master, "x");
    }
}
