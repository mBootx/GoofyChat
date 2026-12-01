//! The audience key: one symmetric key per user, shared with all their friends' devices
//! over Olm. It seals what a user shows to all friends at once: the private part of the
//! profile, notes, stories (their media keys, layers and song) and guestbook entries
//! written on their profile.
//!
//! Each key has an epoch. A new epoch is made when a friendship ends or someone is
//! blocked; blobs keep the epoch they were sealed with, so friends need the old keys to
//! read old stories (they are kept, and backed up).

use crate::{secret::SecretKey, Error, Result};
use serde::{Deserialize, Serialize};

/// What a blob is, so one kind can never be passed off as another.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Purpose {
    /// Bio, banner, fonts, colours, customisation.
    Profile,
    Note,
    /// A story's metadata (media and poster keys, layers, song, size).
    Story,
    /// An entry written on the owner's profile (by a friend).
    Guestbook,
    /// 0.8.1: a post's caption and files.
    Post,
    /// 0.8.1: a comment on one of the owner's posts (by the owner or a friend).
    PostComment,
}

impl Purpose {
    fn as_str(self) -> &'static str {
        match self {
            Purpose::Profile => "profile",
            Purpose::Note => "note",
            Purpose::Story => "story",
            Purpose::Guestbook => "guestbook",
            Purpose::Post => "post",
            Purpose::PostComment => "post_comment",
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct AudienceKey {
    /// The user whose friends hold it.
    pub owner: i64,
    pub epoch: u32,
    pub key: SecretKey,
}

impl AudienceKey {
    /// The first key of a user.
    pub fn generate(owner: i64) -> Self {
        AudienceKey { owner, epoch: 1, key: SecretKey::generate() }
    }

    /// The next epoch, after a friendship ended or a block.
    pub fn rotate(&self) -> Self {
        AudienceKey { owner: self.owner, epoch: self.epoch + 1, key: SecretKey::generate() }
    }

    fn label(&self, purpose: Purpose) -> String {
        format!("goofychat/audience/v1/{}/{}/{}", self.owner, self.epoch, purpose.as_str())
    }

    /// Epoch (u32, big-endian) then the sealed, padded plaintext.
    pub fn seal(&self, purpose: Purpose, plaintext: &[u8]) -> Vec<u8> {
        let mut blob = self.epoch.to_be_bytes().to_vec();
        blob.extend(self.key.seal_labeled(&self.label(purpose), plaintext));
        blob
    }

    /// Which epoch's key opens a blob.
    pub fn epoch_of(blob: &[u8]) -> Result<u32> {
        let epoch = blob.get(..4).ok_or(Error::Format("audience blob"))?;
        Ok(u32::from_be_bytes(epoch.try_into().unwrap()))
    }

    pub fn open(&self, purpose: Purpose, blob: &[u8]) -> Result<Vec<u8>> {
        if Self::epoch_of(blob)? != self.epoch {
            return Err(Error::Decrypt);
        }
        self.key.open_labeled(&self.label(purpose), &blob[4..])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seal_and_open() {
        let key = AudienceKey::generate(5);
        let blob = key.seal(Purpose::Note, b"au cinema");
        assert_eq!(AudienceKey::epoch_of(&blob).unwrap(), 1);
        assert_eq!(key.open(Purpose::Note, &blob).unwrap(), b"au cinema");
        // Wrong purpose, epoch or owner.
        assert!(key.open(Purpose::Story, &blob).is_err());
        let post = key.seal(Purpose::Post, b"vacances");
        assert!(key.open(Purpose::PostComment, &post).is_err(), "a post is no comment");
        assert_eq!(key.open(Purpose::Post, &post).unwrap(), b"vacances");
        assert!(key.rotate().open(Purpose::Note, &blob).is_err());
        let other_owner = AudienceKey { owner: 6, ..key.clone() };
        assert!(other_owner.open(Purpose::Note, &blob).is_err());
        assert!(AudienceKey::epoch_of(&[1, 2]).is_err());
    }

    #[test]
    fn rotation_keeps_old_blobs_readable_with_old_keys() {
        let first = AudienceKey::generate(5);
        let old = first.seal(Purpose::Story, b"old");
        let second = first.rotate();
        assert_eq!(second.epoch, 2);
        let new = second.seal(Purpose::Story, b"new");
        let keys = [first, second];
        for (blob, text) in [(old, &b"old"[..]), (new, b"new")] {
            let epoch = AudienceKey::epoch_of(&blob).unwrap();
            let key = keys.iter().find(|k| k.epoch == epoch).unwrap();
            assert_eq!(key.open(Purpose::Story, &blob).unwrap(), text);
        }
    }

    #[test]
    fn serde() {
        let key = AudienceKey::generate(5);
        let json = serde_json::to_string(&key).unwrap();
        assert_eq!(serde_json::from_str::<AudienceKey>(&json).unwrap(), key);
    }
}
