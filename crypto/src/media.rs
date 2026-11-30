//! File encryption: photos, videos, voice notes, stickers, story media, temp files.
//!
//! Each file has its own random key. The plaintext is padded to its Padmé size class
//! ([`padded_len`]), cut into [`CHUNK`]-byte chunks, and each chunk is sealed with
//! XChaCha20-Poly1305 under a nonce made of a random per-file prefix and the chunk index.
//! The last chunk is marked in the associated data, so a blob cut short is refused.
//! Any chunk can be decrypted alone: videos seek and 1 GB temp files stream.
//!
//! Blob layout: `"GCM1" || prefix (16) || chunk 0 || chunk 1 || ...`, every chunk
//! `CHUNK + 16` bytes. The real length travels with the key inside the encrypted message,
//! story or note, never next to the blob.

use crate::{pad::padme, random_bytes, secret::SecretKey, secret::TAG, Error, Result};

/// Plaintext bytes per chunk.
pub const CHUNK: usize = 64 * 1024;
/// Bytes of one encrypted chunk.
pub const SEALED_CHUNK: usize = CHUNK + TAG;
const MAGIC: &[u8; 4] = b"GCM1";
const PREFIX: usize = 16;
/// Bytes before the first chunk.
pub const HEADER: usize = MAGIC.len() + PREFIX;

/// The padded plaintext length of a file of `len` bytes: its Padmé class, rounded up to
/// whole chunks (at least one).
pub fn padded_len(len: u64) -> u64 {
    let chunk = CHUNK as u64;
    padme(len).max(1).div_ceil(chunk) * chunk
}

pub fn chunk_count(len: u64) -> u64 {
    padded_len(len) / CHUNK as u64
}

/// Size of the encrypted blob of a file of `len` bytes (what the server stores and counts
/// against the quota).
pub fn blob_len(len: u64) -> u64 {
    HEADER as u64 + chunk_count(len) * SEALED_CHUNK as u64
}

/// Byte offset of chunk `index` in the blob, for Range requests.
pub fn chunk_offset(index: u64) -> u64 {
    HEADER as u64 + index * SEALED_CHUNK as u64
}

/// The key and nonce prefix of one file.
pub struct MediaCipher {
    key: SecretKey,
    prefix: [u8; PREFIX],
}

impl MediaCipher {
    /// A new file: random key and prefix.
    pub fn new() -> Self {
        MediaCipher { key: SecretKey::generate(), prefix: random_bytes() }
    }

    /// Reads the prefix from the first [`HEADER`] bytes of a blob.
    pub fn from_header(key: SecretKey, header: &[u8]) -> Result<Self> {
        let header = header.get(..HEADER).ok_or(Error::Format("media header"))?;
        if &header[..MAGIC.len()] != MAGIC {
            return Err(Error::Format("media version"));
        }
        Ok(MediaCipher { key, prefix: header[MAGIC.len()..].try_into().unwrap() })
    }

    pub fn key(&self) -> &SecretKey {
        &self.key
    }

    pub fn header(&self) -> [u8; HEADER] {
        let mut out = [0u8; HEADER];
        out[..MAGIC.len()].copy_from_slice(MAGIC);
        out[MAGIC.len()..].copy_from_slice(&self.prefix);
        out
    }

    fn nonce(&self, index: u64) -> [u8; 24] {
        let mut nonce = [0u8; 24];
        nonce[..PREFIX].copy_from_slice(&self.prefix);
        nonce[PREFIX..].copy_from_slice(&index.to_be_bytes());
        nonce
    }

    fn aad(last: bool) -> [u8; 5] {
        let mut aad = [0u8; 5];
        aad[..4].copy_from_slice(MAGIC);
        aad[4] = u8::from(last);
        aad
    }

    /// Seals chunk `index`. `data` is at most [`CHUNK`] bytes and is zero-padded to a full
    /// chunk (the padding of the file's size class). `last` must be set on the final chunk
    /// ([`chunk_count`] - 1) only.
    pub fn encrypt_chunk(&self, index: u64, data: &[u8], last: bool) -> Vec<u8> {
        assert!(data.len() <= CHUNK, "chunk too large");
        let mut plain = data.to_vec();
        plain.resize(CHUNK, 0);
        self.key.seal_with_nonce(&self.nonce(index), &Self::aad(last), &plain)
    }

    /// Opens chunk `index` ([`CHUNK`] bytes out, padding included).
    pub fn decrypt_chunk(&self, index: u64, sealed: &[u8], last: bool) -> Result<Vec<u8>> {
        if sealed.len() != SEALED_CHUNK {
            return Err(Error::Decrypt);
        }
        self.key.open_with_nonce(&self.nonce(index), &Self::aad(last), sealed)
    }
}

impl Default for MediaCipher {
    fn default() -> Self {
        Self::new()
    }
}

/// Encrypts a whole file in memory; returns its key and the blob to upload.
pub fn encrypt(plain: &[u8]) -> (SecretKey, Vec<u8>) {
    let cipher = MediaCipher::new();
    let chunks = chunk_count(plain.len() as u64);
    let mut blob = Vec::with_capacity(blob_len(plain.len() as u64) as usize);
    blob.extend_from_slice(&cipher.header());
    for index in 0..chunks {
        let start = (index as usize * CHUNK).min(plain.len());
        let end = (start + CHUNK).min(plain.len());
        blob.extend(cipher.encrypt_chunk(index, &plain[start..end], index + 1 == chunks));
    }
    (cipher.key.clone(), blob)
}

/// Decrypts a whole blob of a file of `len` bytes (the length from the message).
pub fn decrypt(key: &SecretKey, blob: &[u8], len: u64) -> Result<Vec<u8>> {
    if blob.len() as u64 != blob_len(len) {
        return Err(Error::Decrypt);
    }
    let cipher = MediaCipher::from_header(key.clone(), blob)?;
    let chunks = chunk_count(len);
    let mut plain = Vec::with_capacity(padded_len(len) as usize);
    for (index, sealed) in blob[HEADER..].chunks(SEALED_CHUNK).enumerate() {
        let index = index as u64;
        plain.extend(cipher.decrypt_chunk(index, sealed, index + 1 == chunks)?);
    }
    plain.truncate(len as usize);
    Ok(plain)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(len: usize) -> Vec<u8> {
        (0..len).map(|i| (i * 31 % 251) as u8).collect()
    }

    #[test]
    fn round_trip_sizes() {
        for len in [0, 1, 1000, CHUNK - 1, CHUNK, CHUNK + 1, 3 * CHUNK + 17, 1_000_000] {
            let plain = sample(len);
            let (key, blob) = encrypt(&plain);
            assert_eq!(blob.len() as u64, blob_len(len as u64), "{len}");
            assert_eq!(decrypt(&key, &blob, len as u64).unwrap(), plain, "{len}");
        }
    }

    #[test]
    fn sizes_are_hidden_in_classes() {
        // Everything up to one chunk looks the same.
        assert_eq!(blob_len(1), blob_len(CHUNK as u64));
        assert_eq!(blob_len(1_000_000), blob_len(1_000_001));
        let len = 50_000_000u64;
        assert!(padded_len(len) >= len && padded_len(len) < len + len / 8 + CHUNK as u64);
    }

    #[test]
    fn refuses_tampering_truncation_and_wrong_key() {
        let plain = sample(3 * CHUNK);
        let (key, blob) = encrypt(&plain);
        let len = plain.len() as u64;
        assert!(decrypt(&SecretKey::generate(), &blob, len).is_err());
        let mut bad = blob.clone();
        bad[HEADER + 10] ^= 1;
        assert!(decrypt(&key, &bad, len).is_err());
        // Dropping the last chunk and claiming a shorter file: the new last chunk was not
        // sealed as last.
        let short = &blob[..blob.len() - SEALED_CHUNK];
        let shorter_len = (chunk_count(len) - 1) * CHUNK as u64;
        assert_eq!(blob_len(shorter_len) as usize, short.len());
        assert!(decrypt(&key, short, shorter_len).is_err());
        // Swapping two chunks.
        let mut swapped = blob.clone();
        let (a, b) = (chunk_offset(0) as usize, chunk_offset(1) as usize);
        let first = swapped[a..a + SEALED_CHUNK].to_vec();
        let second = swapped[b..b + SEALED_CHUNK].to_vec();
        swapped[a..a + SEALED_CHUNK].copy_from_slice(&second);
        swapped[b..b + SEALED_CHUNK].copy_from_slice(&first);
        assert!(decrypt(&key, &swapped, len).is_err());
    }

    #[test]
    fn random_access_chunk() {
        let plain = sample(5 * CHUNK + 3);
        let (key, blob) = encrypt(&plain);
        let len = plain.len() as u64;
        let cipher = MediaCipher::from_header(key, &blob[..HEADER]).unwrap();
        let index = 2u64;
        let at = chunk_offset(index) as usize;
        let chunk = cipher
            .decrypt_chunk(index, &blob[at..at + SEALED_CHUNK], index + 1 == chunk_count(len))
            .unwrap();
        assert_eq!(&chunk[..], &plain[2 * CHUNK..3 * CHUNK]);
    }

    #[test]
    fn streaming_matches_whole_file() {
        // How the app encrypts a temp file chunk by chunk.
        let plain = sample(2 * CHUNK + 5);
        let len = plain.len() as u64;
        let cipher = MediaCipher::new();
        let mut blob = cipher.header().to_vec();
        let chunks = chunk_count(len);
        for index in 0..chunks {
            let start = (index as usize * CHUNK).min(plain.len());
            let end = (start + CHUNK).min(plain.len());
            blob.extend(cipher.encrypt_chunk(index, &plain[start..end], index + 1 == chunks));
        }
        assert_eq!(decrypt(cipher.key(), &blob, len).unwrap(), plain);
    }

    #[test]
    fn bad_header() {
        assert!(MediaCipher::from_header(SecretKey::generate(), b"GCM").is_err());
        assert!(MediaCipher::from_header(SecretKey::generate(), &[0u8; HEADER]).is_err());
    }
}
